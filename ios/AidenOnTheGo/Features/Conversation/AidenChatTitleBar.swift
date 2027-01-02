import SwiftUI
import UIKit

// A chat's top bar: for Workspace chats, a centred glass title capsule in the
// navigation bar that opens the chat's native actions menu; for Bot chats, a
// glass capsule tucked under the Bot's face.

/// The line under a chat's title: an optional coloured status word followed by
/// an optional secondary place ("Working 45m · Aiden Agent").
struct AidenChatTitleStatus: Equatable {
    enum Tone: Equatable {
        /// Where the chat lives, or what the Bot is for.
        case secondary
        /// Busy: the agent or Bot is working right now.
        case accent
        /// It can't go on without the person, or can't answer at all.
        case warning
        /// The last reply failed.
        case danger
    }

    let word: String?
    let place: String?
    let tone: Tone
    /// True while a live run is active (enables ticking elapsed time when `startedAt` is set).
    let isActive: Bool
    /// When the live run started, so a leaf view ticks elapsed time in place
    /// without invalidating the transcript.
    let startedAt: Date?

    /// The joined status string, read by VoiceOver and tests.
    var text: String {
        switch (word, place) {
        case let (word?, place?): "\(word) · \(place)"
        case let (word?, nil): word
        case let (nil, place?): place
        case (nil, nil): ""
        }
    }

    init(_ text: String, tone: Tone = .secondary, isActive: Bool = false, startedAt: Date? = nil) {
        if tone == .secondary {
            self.word = nil
            self.place = text
        } else {
            self.word = text
            self.place = nil
        }
        self.tone = tone
        self.isActive = isActive
        self.startedAt = startedAt
    }

    init(word: String?, place: String?, tone: Tone = .secondary, isActive: Bool = false, startedAt: Date? = nil) {
        self.word = word
        self.place = place
        self.tone = tone
        self.isActive = isActive
        self.startedAt = startedAt
    }

    /// A new kind of status fades into place; text changing within one kind
    /// does not.
    var kind: String { "\(tone)-\(isActive)" }

    private static func withoutEllipsis(_ text: String) -> String {
        var trimmed = text.trimmingCharacters(in: .whitespaces)
        if trimmed.hasSuffix("…") { trimmed.removeLast() }
        if trimmed.hasSuffix("...") { trimmed.removeLast(3) }
        return trimmed.trimmingCharacters(in: .whitespaces)
    }

    /// A Workspace chat: a calm status word while working, waiting, or failed,
    /// followed by where the chat lives (workspace, and machine when several
    /// are paired or else branch).
    static func workspace(
        isStreaming: Bool,
        streamState: AidenStreamState?,
        hasPendingQuestion: Bool = false,
        lastOutcomeFailed: Bool = false,
        liveStart: Date? = nil,
        runningToolName: String? = nil,
        hasLiveText: Bool = false,
        workspaceName: String?,
        branch: String? = nil,
        machine: String? = nil
    ) -> AidenChatTitleStatus? {
        _ = runningToolName
        _ = hasLiveText
        let parts = [workspaceName, nonEmpty(machine) ?? branch].compactMap(nonEmpty)
        let place = parts.isEmpty ? nil : parts.joined(separator: " · ")

        if hasPendingQuestion {
            return AidenChatTitleStatus(word: String(localized: "Has a question"), place: place, tone: .warning)
        }
        if streamState == .waitingForApproval {
            return AidenChatTitleStatus(word: String(localized: "Needs approval"), place: place, tone: .warning)
        }
        if isStreaming {
            return AidenChatTitleStatus(
                word: String(localized: "Working"),
                place: place,
                tone: .accent,
                isActive: true,
                startedAt: liveStart
            )
        }
        if lastOutcomeFailed {
            return AidenChatTitleStatus(word: String(localized: "Failed"), place: place, tone: .danger)
        }
        guard let place else { return nil }
        return AidenChatTitleStatus(word: nil, place: place, tone: .secondary)
    }

    private static func nonEmpty(_ text: String?) -> String? {
        guard let trimmed = text?.trimmingCharacters(in: .whitespacesAndNewlines), !trimmed.isEmpty else {
            return nil
        }
        return trimmed
    }

    /// A Bot chat: what it is doing while it works, why it can't answer when it
    /// can't, and otherwise what it is for, after the machine when several are
    /// paired.
    static func bot(
        state: AidenBotSessionStateKind?,
        statusWord: String?,
        waitsForYou: Bool,
        purpose: String?,
        machine: String? = nil,
        startedAt: Date? = nil
    ) -> AidenChatTitleStatus {
        if waitsForYou { return AidenChatTitleStatus("Waiting for you", tone: .warning) }
        switch state {
        case .running:
            // While the reply's words stream the status line hides; up here it says Writing.
            return AidenChatTitleStatus(
                withoutEllipsis(statusWord ?? "Writing"),
                tone: .accent,
                isActive: true,
                startedAt: startedAt
            )
        case .paused:
            return AidenChatTitleStatus("Paused", tone: .warning)
        case .unavailable:
            return AidenChatTitleStatus("Unavailable", tone: .warning)
        case .needsModel:
            return AidenChatTitleStatus("Needs a model", tone: .warning)
        case .interrupted:
            return AidenChatTitleStatus("Interrupted", tone: .warning)
        case .idle, nil:
            if let statusWord {
                // A message just sent: "Getting ready" before the Mac's state catches up.
                return AidenChatTitleStatus(
                    withoutEllipsis(statusWord),
                    tone: .accent,
                    isActive: true,
                    startedAt: startedAt
                )
            }
            let about = nonEmpty(purpose) ?? "Bot"
            guard let machine = nonEmpty(machine) else { return AidenChatTitleStatus(about) }
            return AidenChatTitleStatus("\(machine) · \(about)")
        }
    }
}

/// A centred glass title capsule in the navigation bar whose tap opens the
/// chat's native actions menu (Rename, Fork, Read response aloud, Files, etc.).
struct AidenChatTitleMenu: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
    @Environment(\.aidenTabPresence) private var tabPresence

    let title: String
    let status: AidenChatTitleStatus?
    let accessibilityHint: String
    let config: AidenSessionSheetConfig
    let actions: AidenSessionActions

    var body: some View {
        Group {
            if let status, status.isActive, let startedAt = status.startedAt, tabPresence.isShowing {
                TimelineView(.periodic(from: startedAt, by: 1)) { context in
                    capsuleButton(at: context.date)
                }
            } else {
                capsuleButton(at: Date())
            }
        }
        .background {
            if reduceTransparency {
                Capsule().fill(palette.raised)
            }
        }
        .modifier(AidenChatTitleGlass(enabled: !reduceTransparency))
        .contentShape(.rect)
    }

    private func capsuleButton(at date: Date) -> some View {
        let word: String? = {
            guard let status, let raw = status.word else { return nil }
            guard status.isActive, let startedAt = status.startedAt else { return raw }
            let elapsed = max(0, date.timeIntervalSince(startedAt))
            return elapsed >= 1 ? "\(raw) \(AidenTurnElapsed.format(elapsed))" : raw
        }()
        return AidenNavBarTitleMenuButton(
            title: title,
            statusWord: word,
            statusPlace: status?.place,
            statusText: AidenChatTitleCapsule.accessibilityValue(status: status, settledAvatar: nil),
            wordColor: status.map { UIColor(statusColor(for: $0.tone)) } ?? UIColor(palette.foreground),
            titleColor: UIColor(palette.foreground),
            placeColor: UIColor(palette.foreground),
            isMonospacedWord: status?.isActive == true && status?.startedAt != nil,
            accessibilityHint: accessibilityHint,
            config: config,
            actions: actions
        )
    }

    private func statusColor(for tone: AidenChatTitleStatus.Tone) -> Color {
        switch tone {
        case .secondary: palette.foreground
        case .accent: palette.activityText
        case .warning: palette.warningText
        case .danger: palette.dangerText
        }
    }
}

/// Native `UIButton` with `showsMenuAsPrimaryAction` for `UINavigationBar`'s
/// principal slot. Keeps the button as a single accessible element with the
/// Large Content Viewer so `UINavigationBar`'s bar-height Dynamic Type cap
/// never exposes unscaled child `StaticText` nodes to accessibility audits.
private struct AidenNavBarTitleMenuButton: UIViewRepresentable {
    let title: String
    let statusWord: String?
    let statusPlace: String?
    let statusText: String
    let wordColor: UIColor
    let titleColor: UIColor
    let placeColor: UIColor
    let isMonospacedWord: Bool
    let accessibilityHint: String
    let config: AidenSessionSheetConfig
    let actions: AidenSessionActions

    func makeUIView(context: Context) -> AidenNavBarTitleMenuControl {
        AidenNavBarTitleMenuControl()
    }

    func updateUIView(_ control: AidenNavBarTitleMenuControl, context: Context) {
        control.apply(
            title: title,
            statusWord: statusWord,
            statusPlace: statusPlace,
            statusText: statusText,
            wordColor: wordColor,
            titleColor: titleColor,
            placeColor: placeColor,
            isMonospacedWord: isMonospacedWord,
            accessibilityHint: accessibilityHint,
            config: config,
            actions: actions
        )
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView: AidenNavBarTitleMenuControl, context: Context) -> CGSize? {
        let intrinsic = uiView.intrinsicContentSize
        let width: CGFloat
        if let proposedWidth = proposal.width, proposedWidth.isFinite {
            width = min(max(120, intrinsic.width), max(120, proposedWidth))
        } else {
            width = max(120, intrinsic.width)
        }
        return CGSize(width: width, height: max(AidenSettingsTokens.minimumHitSize, intrinsic.height))
    }
}

private final class AidenNavBarTitleMenuControl: UIButton {
    private let stackView = UIStackView()
    private let titleLabelView = UILabel()
    private let statusLabelView = UILabel()
    private var lastConfig: AidenSessionSheetConfig?
    private var currentActions: AidenSessionActions?

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = .clear
        showsMenuAsPrimaryAction = true
        maximumContentSizeCategory = .extraExtraLarge
        showsLargeContentViewer = true
        addInteraction(UILargeContentViewerInteraction())

        isAccessibilityElement = true
        accessibilityTraits = .button
        accessibilityIdentifier = "chat-title-capsule"

        stackView.axis = .vertical
        stackView.alignment = .center
        stackView.spacing = 0
        stackView.isUserInteractionEnabled = false
        stackView.isAccessibilityElement = false
        stackView.translatesAutoresizingMaskIntoConstraints = false

        titleLabelView.font = UIFont.preferredFont(forTextStyle: .headline)
        titleLabelView.adjustsFontForContentSizeCategory = true
        titleLabelView.maximumContentSizeCategory = .extraExtraLarge
        titleLabelView.numberOfLines = 1
        titleLabelView.lineBreakMode = .byTruncatingTail
        titleLabelView.textAlignment = .center
        titleLabelView.isAccessibilityElement = false

        statusLabelView.font = UIFont.preferredFont(forTextStyle: .footnote)
        statusLabelView.adjustsFontForContentSizeCategory = true
        statusLabelView.maximumContentSizeCategory = .extraExtraLarge
        statusLabelView.numberOfLines = 1
        statusLabelView.lineBreakMode = .byTruncatingTail
        statusLabelView.textAlignment = .center
        statusLabelView.isAccessibilityElement = false

        stackView.addArrangedSubview(titleLabelView)
        stackView.addArrangedSubview(statusLabelView)
        addSubview(stackView)

        NSLayoutConstraint.activate([
            stackView.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 14),
            stackView.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -14),
            stackView.centerYAnchor.constraint(equalTo: centerYAnchor),
            stackView.topAnchor.constraint(greaterThanOrEqualTo: topAnchor, constant: 2),
            stackView.bottomAnchor.constraint(lessThanOrEqualTo: bottomAnchor, constant: -2),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override var intrinsicContentSize: CGSize {
        let titleSize = titleLabelView.intrinsicContentSize
        let statusSize = statusLabelView.isHidden ? .zero : statusLabelView.intrinsicContentSize
        let width = max(120, max(titleSize.width, statusSize.width) + 28)
        let height = max(AidenSettingsTokens.minimumHitSize, titleSize.height + statusSize.height + 4)
        return CGSize(width: ceil(width), height: ceil(height))
    }

    func apply(
        title: String,
        statusWord: String?,
        statusPlace: String?,
        statusText: String,
        wordColor: UIColor,
        titleColor: UIColor,
        placeColor: UIColor,
        isMonospacedWord: Bool,
        accessibilityHint: String,
        config: AidenSessionSheetConfig,
        actions: AidenSessionActions
    ) {
        let titleChanged = titleLabelView.text != title
        titleLabelView.text = title
        titleLabelView.textColor = titleColor

        let hasStatus = (statusWord != nil) || (statusPlace != nil)
        statusLabelView.isHidden = !hasStatus
        if hasStatus {
            let baseFont = UIFont.preferredFont(forTextStyle: .footnote, compatibleWith: traitCollection)
            let wordFont: UIFont = isMonospacedWord
                ? Self.monospacedDigitFont(from: baseFont)
                : baseFont
            let attributed = NSMutableAttributedString()
            if let statusWord {
                attributed.append(NSAttributedString(
                    string: statusWord,
                    attributes: [.font: wordFont, .foregroundColor: wordColor]
                ))
                if let statusPlace {
                    attributed.append(NSAttributedString(
                        string: " · \(statusPlace)",
                        attributes: [.font: baseFont, .foregroundColor: placeColor]
                    ))
                }
            } else if let statusPlace {
                attributed.append(NSAttributedString(
                    string: statusPlace,
                    attributes: [.font: baseFont, .foregroundColor: placeColor]
                ))
            }
            statusLabelView.attributedText = attributed
        } else {
            statusLabelView.attributedText = nil
        }

        accessibilityLabel = title
        accessibilityValue = statusText
        self.accessibilityHint = accessibilityHint
        largeContentTitle = statusText.isEmpty ? title : "\(title)\n\(statusText)"

        currentActions = actions
        if lastConfig != config {
            lastConfig = config
            menu = UIMenu(children: config.actions.map { action in
                var attributes: UIMenuElement.Attributes = []
                if config.unavailable.contains(action) { attributes.insert(.disabled) }
                if action == .delete { attributes.insert(.destructive) }
                return UIAction(
                    title: config.title(for: action),
                    image: UIImage(systemName: action.systemImage),
                    attributes: attributes
                ) { [weak self] _ in
                    self?.currentActions?.perform(action)
                }
            })
        }

        if titleChanged || hasStatus {
            invalidateIntrinsicContentSize()
        }
    }

    private static func monospacedDigitFont(from base: UIFont) -> UIFont {
        let descriptor = base.fontDescriptor.addingAttributes([
            .featureSettings: [[
                UIFontDescriptor.FeatureKey.type: kNumberSpacingType,
                UIFontDescriptor.FeatureKey.selector: kMonospacedNumbersSelector,
            ]],
        ])
        return UIFont(descriptor: descriptor, size: 0)
    }
}

/// The title and its status line on a glass capsule, used under a Bot's 52pt
/// face. Tapping opens the Bot's profile.
struct AidenChatTitleCapsule: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.aidenTabPresence) private var tabPresence
    @Environment(\.aidenReduceMotion) private var reduceMotion

    let title: String
    let status: AidenChatTitleStatus?
    let accessibilityHint: String
    /// The state the Bot's header avatar is showing. Its face is hidden from
    /// VoiceOver, so a finished or failed turn is spoken here instead.
    var settledAvatar: AidenBotAvatarState? = nil
    let action: () -> Void

    /// What VoiceOver reads after the title: a Done or Something went wrong
    /// the avatar is playing, else the status line.
    static func accessibilityValue(status: AidenChatTitleStatus?, settledAvatar: AidenBotAvatarState?) -> String {
        if let settledAvatar, settledAvatar.isOutcome, let spoken = settledAvatar.accessibilityValue {
            return spoken
        }
        return status?.text ?? ""
    }

    var body: some View {
        Group {
            if let status, status.isActive, let startedAt = status.startedAt, tabPresence.isShowing {
                TimelineView(.periodic(from: startedAt, by: 1)) { context in
                    capsuleButton(at: context.date)
                }
            } else {
                capsuleButton(at: Date())
            }
        }
        .background {
            if reduceTransparency {
                Capsule().fill(palette.raised)
            }
        }
        .modifier(AidenChatTitleGlass(
            enabled: !reduceTransparency,
            darkTint: colorScheme == .dark ? palette.canvas.opacity(0.65) : nil
        ))
        .contentShape(.rect)
    }

    private func capsuleButton(at date: Date) -> some View {
        let word: String? = {
            guard let status, let raw = status.word else { return nil }
            guard status.isActive, let startedAt = status.startedAt else { return raw }
            let elapsed = max(0, date.timeIntervalSince(startedAt))
            return elapsed >= 1 ? "\(raw) \(AidenTurnElapsed.format(elapsed))" : raw
        }()
        let placeColor = colorScheme == .dark ? UIColor.white : UIColor(palette.foreground)
        let wordColor: UIColor = status.map { UIColor(statusColor(for: $0.tone)) } ?? placeColor
        return AidenBotTitleCapsuleButton(
            title: title,
            statusWord: word,
            statusPlace: status?.place,
            statusText: Self.accessibilityValue(status: status, settledAvatar: settledAvatar),
            wordColor: wordColor,
            titleColor: UIColor(palette.foreground),
            placeColor: placeColor,
            isMonospacedWord: status?.isActive == true && status?.startedAt != nil,
            isAccessibilitySize: dynamicTypeSize.isAccessibilitySize,
            reduceMotion: reduceMotion,
            accessibilityHint: accessibilityHint,
            action: action
        )
    }

    private func statusColor(for tone: AidenChatTitleStatus.Tone) -> Color {
        switch tone {
        case .secondary: colorScheme == .dark ? .white : palette.foreground
        case .accent: palette.activityText
        case .warning: palette.warningText
        case .danger: palette.dangerText
        }
    }
}

/// Native `UIButton` for the Bot stacked title capsule. Mirrors
/// `AidenNavBarTitleMenuButton` so the glass capsule stays one accessible button
/// element with Large Content Viewer and multiline AX5 wrapping, without leaking
/// duplicate inner `StaticText` nodes through `.glassEffect`.
private struct AidenBotTitleCapsuleButton: UIViewRepresentable {
    let title: String
    let statusWord: String?
    let statusPlace: String?
    let statusText: String
    let wordColor: UIColor
    let titleColor: UIColor
    let placeColor: UIColor
    let isMonospacedWord: Bool
    let isAccessibilitySize: Bool
    let reduceMotion: Bool
    let accessibilityHint: String
    let action: () -> Void

    func makeUIView(context: Context) -> AidenBotTitleCapsuleControl {
        AidenBotTitleCapsuleControl()
    }

    func updateUIView(_ control: AidenBotTitleCapsuleControl, context: Context) {
        control.apply(
            title: title,
            statusWord: statusWord,
            statusPlace: statusPlace,
            statusText: statusText,
            wordColor: wordColor,
            titleColor: titleColor,
            placeColor: placeColor,
            isMonospacedWord: isMonospacedWord,
            isAccessibilitySize: isAccessibilitySize,
            reduceMotion: reduceMotion,
            accessibilityHint: accessibilityHint,
            action: action
        )
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView: AidenBotTitleCapsuleControl, context: Context) -> CGSize? {
        let maxWidth: CGFloat = if let proposedWidth = proposal.width, proposedWidth.isFinite, proposedWidth > 0 {
            proposedWidth
        } else {
            360
        }
        return uiView.measuredSize(maxWidth: maxWidth, isAccessibilitySize: isAccessibilitySize)
    }
}

private final class AidenBotTitleCapsuleControl: UIButton {
    private let stackView = UIStackView()
    private let titleLabelView = UILabel()
    private let statusLabelView = UILabel()
    private var topConstraint: NSLayoutConstraint!
    private var bottomConstraint: NSLayoutConstraint!
    private var tapAction: (() -> Void)?
    private var reduceMotion = false

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = .clear
        showsLargeContentViewer = true
        addInteraction(UILargeContentViewerInteraction())
        addTarget(self, action: #selector(handleTap), for: .touchUpInside)

        isAccessibilityElement = true
        accessibilityTraits = .button
        accessibilityIdentifier = "chat-title-capsule"

        stackView.axis = .vertical
        stackView.alignment = .center
        stackView.spacing = 0
        stackView.isUserInteractionEnabled = false
        stackView.isAccessibilityElement = false
        stackView.translatesAutoresizingMaskIntoConstraints = false

        titleLabelView.font = UIFont.preferredFont(forTextStyle: .headline)
        titleLabelView.adjustsFontForContentSizeCategory = true
        titleLabelView.numberOfLines = 2
        titleLabelView.lineBreakMode = .byTruncatingTail
        titleLabelView.textAlignment = .center
        titleLabelView.isAccessibilityElement = false

        statusLabelView.font = UIFont.preferredFont(forTextStyle: .footnote)
        statusLabelView.adjustsFontForContentSizeCategory = true
        statusLabelView.numberOfLines = 0
        statusLabelView.lineBreakMode = .byTruncatingTail
        statusLabelView.textAlignment = .center
        statusLabelView.isAccessibilityElement = false

        stackView.addArrangedSubview(titleLabelView)
        stackView.addArrangedSubview(statusLabelView)
        addSubview(stackView)

        topConstraint = stackView.topAnchor.constraint(greaterThanOrEqualTo: topAnchor, constant: 4)
        bottomConstraint = stackView.bottomAnchor.constraint(lessThanOrEqualTo: bottomAnchor, constant: -4)
        NSLayoutConstraint.activate([
            stackView.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 14),
            stackView.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -14),
            stackView.centerYAnchor.constraint(equalTo: centerYAnchor),
            topConstraint,
            bottomConstraint,
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override var isHighlighted: Bool {
        didSet {
            guard isHighlighted != oldValue else { return }
            let target: CGAffineTransform = isHighlighted ? CGAffineTransform(scaleX: 0.98, y: 0.98) : .identity
            if reduceMotion {
                transform = target
            } else {
                UIView.animate(withDuration: 0.14, delay: 0, options: [.beginFromCurrentState, .allowUserInteraction]) {
                    self.transform = target
                }
            }
        }
    }

    @objc private func handleTap() {
        tapAction?()
    }

    func measuredSize(maxWidth: CGFloat, isAccessibilitySize: Bool) -> CGSize {
        let verticalPadding: CGFloat = isAccessibilitySize ? AidenSpacing.s : 4
        let horizontalPadding: CGFloat = 28
        let textMaxWidth = max(120 - horizontalPadding, maxWidth - horizontalPadding)
        let titleSize = titleLabelView.sizeThatFits(CGSize(width: textMaxWidth, height: .greatestFiniteMagnitude))
        let statusSize = statusLabelView.isHidden
            ? .zero
            : statusLabelView.sizeThatFits(CGSize(width: textMaxWidth, height: .greatestFiniteMagnitude))
        let width = min(maxWidth, max(120, ceil(max(titleSize.width, statusSize.width)) + horizontalPadding))
        let height = max(AidenSettingsTokens.minimumHitSize, ceil(titleSize.height + statusSize.height) + verticalPadding * 2)
        return CGSize(width: width, height: height)
    }

    func apply(
        title: String,
        statusWord: String?,
        statusPlace: String?,
        statusText: String,
        wordColor: UIColor,
        titleColor: UIColor,
        placeColor: UIColor,
        isMonospacedWord: Bool,
        isAccessibilitySize: Bool,
        reduceMotion: Bool,
        accessibilityHint: String,
        action: @escaping () -> Void
    ) {
        self.tapAction = action
        self.reduceMotion = reduceMotion

        let verticalPadding: CGFloat = isAccessibilitySize ? AidenSpacing.s : 4
        topConstraint.constant = verticalPadding
        bottomConstraint.constant = -verticalPadding

        titleLabelView.font = UIFont.preferredFont(forTextStyle: .headline, compatibleWith: traitCollection)
        titleLabelView.numberOfLines = isAccessibilitySize ? 0 : 2
        titleLabelView.text = title
        titleLabelView.textColor = titleColor

        let hasStatus = (statusWord != nil) || (statusPlace != nil)
        statusLabelView.isHidden = !hasStatus
        if hasStatus {
            let baseFont = UIFont.preferredFont(forTextStyle: .footnote, compatibleWith: traitCollection)
            let wordFont: UIFont = isMonospacedWord
                ? Self.monospacedDigitFont(from: baseFont)
                : baseFont
            let attributed = NSMutableAttributedString()
            if let statusWord {
                attributed.append(NSAttributedString(
                    string: statusWord,
                    attributes: [.font: wordFont, .foregroundColor: wordColor]
                ))
                if let statusPlace {
                    attributed.append(NSAttributedString(
                        string: " · \(statusPlace)",
                        attributes: [.font: baseFont, .foregroundColor: placeColor]
                    ))
                }
            } else if let statusPlace {
                attributed.append(NSAttributedString(
                    string: statusPlace,
                    attributes: [.font: baseFont, .foregroundColor: placeColor]
                ))
            }
            statusLabelView.attributedText = attributed
        } else {
            statusLabelView.attributedText = nil
        }

        accessibilityLabel = title
        accessibilityValue = statusText
        self.accessibilityHint = accessibilityHint
        largeContentTitle = statusText.isEmpty ? title : "\(title)\n\(statusText)"
        invalidateIntrinsicContentSize()
    }

    private static func monospacedDigitFont(from base: UIFont) -> UIFont {
        let descriptor = base.fontDescriptor.addingAttributes([
            .featureSettings: [[
                UIFontDescriptor.FeatureKey.type: kNumberSpacingType,
                UIFontDescriptor.FeatureKey.selector: kMonospacedNumbersSelector,
            ]],
        ])
        return UIFont(descriptor: descriptor, size: 0)
    }
}

private struct AidenChatTitleGlass: ViewModifier {
    let enabled: Bool
    var darkTint: Color? = nil

    @ViewBuilder
    func body(content: Content) -> some View {
        if enabled {
            if let darkTint {
                content.glassEffect(.regular.tint(darkTint).interactive(), in: Capsule())
            } else {
                content.glassEffect(.regular.interactive(), in: Capsule())
            }
        } else {
            content
        }
    }
}

/// A Bot's face in the middle of the bar, over its name capsule (which sits just
/// under the bar).
/// It opens what the capsule opens, so VoiceOver hears the capsule alone.
struct AidenChatHeaderAvatar<Avatar: View>: View {
    static var size: CGFloat { 52 }

    let action: () -> Void
    @ViewBuilder let avatar: Avatar

    var body: some View {
        Button(action: action) {
            avatar
                .frame(width: Self.size, height: Self.size)
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        // Bar items are 44pt high: the face reaches a little past the bar's
        // edges, toward the capsule, and is tappable inside the bar.
        .frame(width: Self.size, height: 44)
        .contentShape(.rect)
        .accessibilityHidden(true)
    }
}

/// The name capsule under a Bot's avatar, centred just below the bar.
struct AidenChatStackedTitle: View {
    let capsule: AidenChatTitleCapsule

    var body: some View {
        capsule
            .frame(maxWidth: .infinity)
            .padding(.horizontal, AidenSpacing.l)
            // Tucked up against the face, which reaches past the bar's edge.
            .padding(.top, -10)
            .padding(.bottom, 6)
    }
}
