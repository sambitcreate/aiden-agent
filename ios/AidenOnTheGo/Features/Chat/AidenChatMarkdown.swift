import MarkdownUI
import SwiftUI
import UIKit
import UniformTypeIdentifiers

enum AidenMessageActionContent {
    static func copyText(
        for message: AidenChatMessage,
        presentationStyle: AidenChatPresentationStyle = .workspace
    ) -> String? {
        guard !message.text.isEmpty else { return nil }
        guard message.role == .assistant else { return message.text }
        let text = presentationStyle == .botMessages
            ? AidenBotReplyProjection.resolve(
                text: message.text,
                timeline: message.timeline,
                isActive: false
            ).finalText
            : message.text
        return text.isEmpty ? nil : text
    }
}

struct AidenMessageTextView: View {
    let role: AidenChatRole
    let content: String
    var isStreaming = false

    @ViewBuilder
    var body: some View {
        if role == .assistant {
            AidenMarkdownView(content: content, isStreaming: isStreaming)
                .frame(maxWidth: .infinity, alignment: .leading)
        } else {
            Text(verbatim: content)
                .font(.body)
                .textSelection(.enabled)
        }
    }
}

enum AidenMarkdownFallbackReason: Equatable {
    case tooManyCharacters
    case tooManyLines
}

enum AidenMarkdownRenderingPolicy {
    static let maximumCharacterCount = 80_000
    static let maximumLineCount = 2_000

    static func fallbackReason(for content: String) -> AidenMarkdownFallbackReason? {
        if content.count > maximumCharacterCount { return .tooManyCharacters }

        var lineCount = 1
        var previousWasCarriageReturn = false
        for scalar in content.unicodeScalars {
            switch scalar.value {
            case 0x0A:
                if !previousWasCarriageReturn { lineCount += 1 }
                previousWasCarriageReturn = false
            case 0x0D:
                lineCount += 1
                previousWasCarriageReturn = true
            case 0x2028, 0x2029:
                lineCount += 1
                previousWasCarriageReturn = false
            default:
                previousWasCarriageReturn = false
            }
            if lineCount > maximumLineCount { return .tooManyLines }
        }
        return nil
    }
}

enum AidenMarkdownDocument {
    static func plainText(from content: String) -> String {
        MarkdownContent(content).renderPlainText()
    }
}

/// Renders a reply as one view per Markdown chunk: settled chunks reuse their
/// cached parse and skip re-rendering (`.equatable()`), and only the open tail
/// sees new text while a reply streams. Settled messages use the same layout,
/// so a finished reply keeps its exact position when it settles.
/// Callers streaming across distinct messages should key `AidenMarkdownView`
/// by message identity (`.id(message.id)`).
struct AidenMarkdownView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.aidenLowPowerMode) private var lowPowerMode
    let content: String
    /// While true, a chunk whose text was entirely off screen in the previous
    /// render fades in once, and an active streaming prose tail holds its lines
    /// and fades newly arrived deltas with opacity-only `AidenMotion.fade`.
    /// Nothing animates under Reduce Motion or Low Power Mode.
    var isStreaming = false
    @State private var renderedLength = AidenRenderedMarkdownLength()
    @State private var deltaTracker = AidenStreamingDeltaTracker()

    static let chunkFadeDuration: TimeInterval = 0.18

    var body: some View {
        Group {
            if content.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                Text(verbatim: " ")
            } else if AidenMarkdownRenderingPolicy.fallbackReason(for: content) != nil {
                Text(verbatim: content)
                    .font(.body)
                    .foregroundStyle(palette.foreground)
                    .fixedSize(horizontal: false, vertical: true)
            } else {
                let chunks = AidenMarkdownContentCache.shared.chunks(for: content, streaming: isStreaming)
                let fading = isStreaming && !reduceMotion && !lowPowerMode
                    ? AidenMarkdownChunkReveal.newChunkIndices(
                        chunks,
                        previouslyRenderedUTF8Count: renderedLength.record(content)
                    )
                    : []
                let lastIndex = chunks.last?.index
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(chunks, id: \.index) { chunk in
                        AidenMarkdownChunkView(
                            chunk: chunk,
                            fadesIn: fading.contains(chunk.index),
                            isStreaming: isStreaming,
                            isTail: chunk.index == lastIndex,
                            deltaTracker: deltaTracker
                        )
                        .equatable()
                    }
                }
                    .markdownTheme(.aidenChat(colorScheme: colorScheme, palette: palette))
                    .markdownImageProvider(AidenMarkdownNoNetworkImageProvider())
                    .markdownTextStyle {
                        ForegroundColor(palette.foreground)
                        BackgroundColor(nil)
                    }
                    .markdownTextStyle(\.code) {
                        FontFamilyVariant(.monospaced)
                        FontSize(.em(0.88))
                        BackgroundColor(Color(.tertiarySystemGroupedBackground))
                    }
                    .markdownBlockStyle(\.paragraph) { configuration in
                        configuration.label
                            .fixedSize(horizontal: false, vertical: true)
                            .relativeLineSpacing(.em(0.18))
                            .markdownMargin(top: 0, bottom: AidenMarkdownChunkSpacing.paragraphBottom)
                    }
                    .environment(\.openURL, OpenURLAction { url in
                        AidenLinkOpener.handleOpenURL(url)
                    })
            }
        }
        .textSelection(.enabled)
        .onChange(of: isStreaming) { _, streaming in
            if !streaming { deltaTracker.reset() }
        }
    }
}

/// How much text the previous render of one markdown view showed. Read and
/// updated while the body is evaluated; it is not observed, so recording a
/// render never triggers another one.
private final class AidenRenderedMarkdownLength {
    private var utf8Count: Int?

    /// Returns the previous render's length (nil on the first render) and
    /// records `content` as the latest.
    func record(_ content: String) -> Int? {
        defer { utf8Count = content.utf8.count }
        return utf8Count
    }
}

/// One chunk of a rendered reply. Equal chunks skip their body, so a sealed
/// chunk is not re-laid out while the tail streams.
private struct AidenMarkdownChunkView: View, Equatable {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.aidenLowPowerMode) private var lowPowerMode
    let chunk: AidenMarkdownChunk
    let isStreaming: Bool
    let isTail: Bool
    let deltaTracker: AidenStreamingDeltaTracker
    @State private var isRevealed: Bool
    @State private var proseCache = AidenStreamingProseCache()

    init(
        chunk: AidenMarkdownChunk,
        fadesIn: Bool,
        isStreaming: Bool = false,
        isTail: Bool = false,
        deltaTracker: AidenStreamingDeltaTracker = AidenStreamingDeltaTracker()
    ) {
        self.chunk = chunk
        self.isStreaming = isStreaming
        self.isTail = isTail
        self.deltaTracker = deltaTracker
        _isRevealed = State(initialValue: !fadesIn)
    }

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.chunk.leadingGap == rhs.chunk.leadingGap
            && lhs.chunk.text == rhs.chunk.text
            && lhs.isStreaming == rhs.isStreaming
            && lhs.isTail == rhs.isTail
    }

    var body: some View {
        Group {
            if let open = chunk.openCode {
                // Drawn here, not through Markdown, so the block keeps its identity (and
                // the copy button its state) as its text grows token by token.
                AidenCodeBlockView(
                    source: open.code,
                    language: AidenCodeBlockView.languageName(fromFenceInfo: open.info),
                    isOpen: true
                )
            } else if isStreaming, isTail, AidenStreamingInlineProse.isPlainParagraph(chunk.text) {
                let attributed = proseCache.attributedString(
                    for: chunk.text,
                    palette: palette,
                    colorScheme: colorScheme,
                    dynamicTypeSize: dynamicTypeSize
                )
                let arrivals = (!reduceMotion && !lowPowerMode)
                    ? deltaTracker.record(
                        chunkIndex: chunk.index,
                        characterCount: attributed.characters.count,
                        isStreaming: true
                    )
                    : []
                let bodySize = AidenMarkdownMetrics.bodySize(for: dynamicTypeSize)
                AidenArrivingText(
                    text: attributed,
                    arrivals: arrivals,
                    holdsLines: true,
                    clock: deltaTracker.now
                ) { text in
                    text
                        .font(.system(size: bodySize))
                        .foregroundStyle(palette.foreground)
                        .lineSpacing(bodySize * 0.18)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .padding(.bottom, AidenMarkdownChunkSpacing.paragraphBottom)
            } else {
                MarkdownUI.Markdown(chunk.content)
            }
        }
            .padding(.top, chunk.leadingGap)
            .opacity(isRevealed ? 1 : 0)
            .onAppear {
                guard !isRevealed else { return }
                withAidenMotion(.fade, reduceMotion: reduceMotion || lowPowerMode) {
                    isRevealed = true
                }
            }
    }
}

/// Non-observable cache for the streaming tail's parsed inline `AttributedString`
/// so body re-evaluations without new text skip Markdown re-parsing.
private final class AidenStreamingProseCache {
    private var lastText: String?
    private var lastAccentHex: String?
    private var lastIsDark: Bool?
    private var lastDynamicTypeSize: DynamicTypeSize?
    private var lastAttributed: AttributedString?

    func attributedString(
        for text: String,
        palette: AidenPalette,
        colorScheme: ColorScheme,
        dynamicTypeSize: DynamicTypeSize
    ) -> AttributedString {
        let isDark = colorScheme == .dark
        if lastText == text,
           lastAccentHex == palette.accentHex,
           lastIsDark == isDark,
           lastDynamicTypeSize == dynamicTypeSize,
           let lastAttributed {
            return lastAttributed
        }
        let parsed = AidenStreamingInlineProse.attributedString(
            from: text,
            palette: palette,
            colorScheme: colorScheme,
            dynamicTypeSize: dynamicTypeSize
        )
        lastText = text
        lastAccentHex = palette.accentHex
        lastIsDark = isDark
        lastDynamicTypeSize = dynamicTypeSize
        lastAttributed = parsed
        return parsed
    }
}

/// Identifies single prose paragraphs eligible for per-delta `AidenArrivingText`
/// rendering with `lineHold` while streaming, and converts their inline Markdown
/// into a styled `AttributedString` (including clean bare HTTPS URL display).
enum AidenStreamingInlineProse {
    static func isPlainParagraph(_ text: String) -> Bool {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return false }
        if text.contains("\n\n") || text.contains("\r\n\r\n") { return false }
        for rawLine in text.split(separator: "\n", omittingEmptySubsequences: false) {
            let line = rawLine.hasSuffix("\r") ? rawLine.dropLast() : rawLine
            if line.hasPrefix("    ") || line.hasPrefix("\t") { return false }
            let leading = line.drop(while: { $0 == " " })
            guard let first = leading.first else { continue }
            if "#>|`~".contains(first) { return false }
            if "-*+".contains(first) {
                let after = leading.dropFirst()
                if after.isEmpty || after.first == " " || after.first == "\t" { return false }
                if leading.allSatisfy({ $0 == first || $0 == " " || $0 == "\t" }), leading.count >= 3 {
                    return false
                }
            }
            if first == "=" || first == "-", leading.allSatisfy({ $0 == first || $0 == " " || $0 == "\t" }) {
                return false
            }
            if first.isNumber {
                let digits = leading.prefix(while: { $0.isASCII && $0.isNumber })
                let rest = leading.dropFirst(digits.count)
                if let sep = rest.first, sep == "." || sep == ")",
                   let after = rest.dropFirst().first, after == " " || after == "\t" {
                    return false
                }
            }
        }
        return true
    }

    static func attributedString(
        from markdown: String,
        palette: AidenPalette,
        colorScheme: ColorScheme,
        dynamicTypeSize: DynamicTypeSize
    ) -> AttributedString {
        let cleaned = AidenMarkdownBareURLCleaner.clean(markdown, preservesTrailingOpenURL: true)
        let options = AttributedString.MarkdownParsingOptions(
            interpretedSyntax: .inlineOnlyPreservingWhitespace
        )
        var attributed = (try? AttributedString(markdown: cleaned, options: options))
            ?? AttributedString(cleaned)
        let bodySize = AidenMarkdownMetrics.bodySize(for: dynamicTypeSize)
        let codeSize = bodySize * AidenMarkdownMetrics.codeScale
        let codeBackground = AidenMarkdownMetrics.codeBackground(for: colorScheme)

        for run in attributed.runs {
            let range = run.range
            if let intent = run.inlinePresentationIntent, intent.contains(.code) {
                attributed[range].font = .system(size: codeSize, design: .monospaced)
                attributed[range].backgroundColor = codeBackground
            }
            if run.link != nil {
                attributed[range].foregroundColor = palette.accent
                attributed[range].underlineStyle = .single
            }
        }
        return attributed
    }
}

/// Opacity-only arrival fade for one newly streamed text delta.
/// Strictly opacity-only on `AidenMotion.fade` (0.18s); no blur or shaders.
private struct AidenArrivalFade<Content: View>: View, Equatable {
    let time: TimeInterval
    let duration: TimeInterval
    let contentKey: AidenArrivingText<Content>.ChunkKey
    let clock: () -> TimeInterval
    @ViewBuilder let content: () -> Content
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.aidenLowPowerMode) private var lowPowerMode
    @State private var opacity: Double
    @State private var animatedTime: TimeInterval?

    nonisolated static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.time == rhs.time
            && lhs.duration == rhs.duration
            && lhs.contentKey == rhs.contentKey
    }

    init(
        at time: TimeInterval,
        duration: TimeInterval = AidenMarkdownChunkReveal.deltaFadeDuration,
        contentKey: AidenArrivingText<Content>.ChunkKey,
        clock: @escaping () -> TimeInterval,
        @ViewBuilder content: @escaping () -> Content
    ) {
        self.time = time
        self.duration = duration
        self.contentKey = contentKey
        self.clock = clock
        self.content = content
        let elapsed = max(0, clock() - time)
        let u = min(1, max(0, elapsed / max(0.01, duration)))
        _opacity = State(initialValue: 1 - (1 - u) * (1 - u))
        _animatedTime = State(initialValue: nil)
    }

    var body: some View {
        content()
            .opacity(reduceMotion || lowPowerMode ? 1 : opacity)
            .onAppear { startFadeIfNeeded() }
            .onChange(of: time) { _, _ in startFadeIfNeeded() }
    }

    private func startFadeIfNeeded() {
        guard animatedTime != time else { return }
        animatedTime = time
        guard !reduceMotion, !lowPowerMode else {
            opacity = 1
            return
        }
        let elapsed = max(0, clock() - time)
        let remaining = duration - elapsed
        guard remaining > 0.02 else {
            opacity = 1
            return
        }
        let u = min(1, max(0, elapsed / max(0.01, duration)))
        var snap = Transaction(animation: nil)
        snap.disablesAnimations = true
        withTransaction(snap) {
            opacity = 1 - (1 - u) * (1 - u)
        }
        if elapsed < 0.01 {
            withAidenMotion(.fade, reduceMotion: reduceMotion) {
                opacity = 1
            }
        } else {
            withAnimation(.easeOut(duration: remaining)) {
                opacity = 1
            }
        }
    }
}

private enum AidenArrivingTextStorage {
    static let lineHold: AttributedString = {
        var hold = AttributedString(String(repeating: "\u{200B}\u{2060}", count: 6))
        hold.foregroundColor = .clear
        return hold
    }()
}

/// Active streaming prose text that holds its trailing line against widow/orphan
/// line-jumps (`lineHold`) and fades newly arrived deltas with opacity-only
/// `AidenMotion.fade`. VoiceOver and selection see the real un-held text via
/// `accessibilityRepresentation`, and both `lineHold` and overlays drop cleanly
/// on settle or under Reduce Motion / Low Power Mode.
struct AidenArrivingText<Styled: View>: View {
    let text: AttributedString
    let arrivals: [AidenStreamingTextArrival]
    var knownLength: Int? = nil
    var holdsLines = false
    var clock: () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }
    @ViewBuilder let style: (Text) -> Styled

    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.aidenLowPowerMode) private var lowPowerMode
    @State private var settledGeneration = 0

    /// Clear run of zero-width spaces and word joiners appended while streaming
    /// so SwiftUI does not pull the previous line's last word onto a short last
    /// line and jump it back on the next token. Allocated once in `AidenArrivingTextStorage`.
    static var lineHold: AttributedString { AidenArrivingTextStorage.lineHold }

    var body: some View {
        let _ = settledGeneration
        let now = clock()
        let active: [AidenStreamingTextArrival] = (reduceMotion || lowPowerMode)
            ? []
            : arrivals.filter { now - $0.time < $0.duration }
        let holding = holdsLines

        if !holding, active.isEmpty {
            style(Text(text))
        } else {
            let ends = active.map { $0.time + $0.duration }.max()
            let split = Self.splitChunks(text, active: active, knownLength: knownLength)
            ZStack(alignment: .topLeading) {
                style(Text(Self.selectableText(holding ? text : split.base, holding: holding)))
                if holding {
                    style(Text(split.base + Self.lineHold))
                        .allowsHitTesting(false)
                        .accessibilityHidden(true)
                }
                if !split.overlays.isEmpty {
                    ForEach(split.overlays, id: \.offset) { slice in
                        AidenArrivalFade(
                            at: slice.time,
                            duration: slice.duration,
                            contentKey: slice.key(holding: holding),
                            clock: clock
                        ) {
                            style(Text(slice.heldText(holding: holding)))
                        }
                        .equatable()
                    }
                    .allowsHitTesting(false)
                    .accessibilityHidden(true)
                }
            }
            .modifier(ReadsAs(text: text, style: style))
            .task(id: ends) {
                guard let ends else { return }
                let remaining = ends - clock()
                if remaining > 0 {
                    try? await Task.sleep(for: .seconds(max(0.01, remaining)))
                }
                guard !Task.isCancelled else { return }
                settledGeneration &+= 1
            }
        }
    }

    /// Ensures VoiceOver reads the single un-held text without `lineHold`
    /// characters or duplicate overlay layers.
    private struct ReadsAs: ViewModifier {
        let text: AttributedString
        let style: (Text) -> Styled

        func body(content: Content) -> some View {
            content.accessibilityRepresentation { style(Text(text)) }
        }
    }

    static func selectableText(_ text: AttributedString, holding: Bool) -> AttributedString {
        guard holding else { return text }
        var clear = text
        hide(&clear, from: clear.startIndex, to: clear.endIndex)
        return clear
    }

    /// Clears ink, underlines, and inline backgrounds across `lower..<upper`
    /// without changing glyph metrics or line breaking.
    static func hide(
        _ text: inout AttributedString,
        from lower: AttributedString.Index,
        to upper: AttributedString.Index
    ) {
        guard lower < upper else { return }
        let range = lower..<upper
        text[range].foregroundColor = .clear
        text[range].underlineStyle = nil
        text[range][AttributeScopes.SwiftUIAttributes.BackgroundColorAttribute.self] = nil
        text[range][AttributeScopes.UIKitAttributes.BackgroundColorAttribute.self] = nil
    }

    /// O(1)-sized identity key for an active delta overlay.
    struct ChunkKey: Equatable {
        var offset: Int
        var endOffset: Int
        var layoutEndOffset: Int
        var holding: Bool
        var characters: AttributedString
    }

    struct ChunkSlice: Equatable {
        var time: TimeInterval
        var source = AttributedString()
        var startIndex: AttributedString.Index?
        var endIndex: AttributedString.Index?
        var layoutEndIndex: AttributedString.Index?
        var offset = 0
        var endOffset = 0
        var layoutEndOffset = 0
        var duration: TimeInterval = AidenMarkdownChunkReveal.deltaFadeDuration
        var characters = AttributedString()

        func heldText(holding: Bool) -> AttributedString {
            let sourceChars = source.characters
            let layoutEnd = layoutEndIndex ?? endIndex ?? sourceChars.endIndex
            var slice = AttributedString(source[sourceChars.startIndex..<layoutEnd])
            // Derive indices strictly from `slice`'s own character view (never
            // reusing indices belonging to `source`).
            let sliceChars = slice.characters
            let sliceCount = sliceChars.count
            let clampedStart = min(max(offset, 0), sliceCount)
            let clampedEnd = min(max(endOffset, clampedStart), sliceCount)
            let sliceStart = sliceChars.index(sliceChars.startIndex, offsetBy: clampedStart)
            let sliceEnd = sliceChars.index(sliceChars.startIndex, offsetBy: clampedEnd)
            AidenArrivingText.hide(&slice, from: sliceChars.startIndex, to: sliceStart)
            AidenArrivingText.hide(&slice, from: sliceEnd, to: sliceChars.endIndex)
            return holding ? slice + AidenArrivingText.lineHold : slice
        }

        func key(holding: Bool) -> ChunkKey {
            ChunkKey(
                offset: offset,
                endOffset: endOffset,
                layoutEndOffset: layoutEndOffset,
                holding: holding,
                characters: characters
            )
        }
    }

    /// Resolves active chunk boundaries in a single backwards walk from
    /// `endIndex` (`O(active tail)`) and returns the settled base string plus
    /// character-exact overlay slices for each active delta.
    static func splitChunks(
        _ text: AttributedString,
        active: [AidenStreamingTextArrival],
        knownLength: Int? = nil
    ) -> (base: AttributedString, overlays: [ChunkSlice], count: Int) {
        let sorted = active.sorted { $0.offset < $1.offset }
        guard !sorted.isEmpty else {
            return (text, [], knownLength ?? text.characters.count)
        }
        let characters = text.characters
        let count = knownLength ?? characters.count
        var indices = Array(repeating: characters.endIndex, count: sorted.count)
        var offsets = Array(repeating: count, count: sorted.count)
        var cursor = characters.endIndex
        var cursorOffset = count
        for i in stride(from: sorted.count - 1, through: 0, by: -1) {
            let clamped = min(max(sorted[i].offset, 0), count)
            let delta = clamped - cursorOffset
            if delta < 0 {
                cursor = characters.index(cursor, offsetBy: delta, limitedBy: characters.startIndex)
                    ?? characters.startIndex
                cursorOffset = clamped
            }
            indices[i] = cursor
            offsets[i] = cursorOffset
        }
        var base = text
        hide(&base, from: indices[0], to: characters.endIndex)
        var overlays: [ChunkSlice] = []
        overlays.reserveCapacity(sorted.count)
        for i in 0..<sorted.count {
            let startIdx = indices[i]
            let endIdx = i + 1 < sorted.count ? indices[i + 1] : characters.endIndex
            let startOff = offsets[i]
            let endOff = i + 1 < sorted.count ? offsets[i + 1] : count
            var layoutEndIdx = endIdx
            var layoutEndOff = endOff
            if layoutEndIdx > characters.startIndex {
                let prevIdx = characters.index(before: layoutEndIdx)
                if !characters[prevIdx].isWhitespace {
                    while layoutEndIdx < characters.endIndex, !characters[layoutEndIdx].isWhitespace {
                        layoutEndIdx = characters.index(after: layoutEndIdx)
                        layoutEndOff += 1
                    }
                }
            }
            overlays.append(ChunkSlice(
                time: sorted[i].time,
                source: text,
                startIndex: startIdx,
                endIndex: endIdx,
                layoutEndIndex: layoutEndIdx,
                offset: startOff,
                endOffset: endOff,
                layoutEndOffset: layoutEndOff,
                duration: sorted[i].duration,
                characters: AttributedString(text[startIdx..<endIdx])
            ))
        }
        return (base, overlays, count)
    }
}

// MARK: - Horizontal Overflow Fade

extension View {
    /// Fades a horizontal scroll view's leading and trailing edges (32pt) when
    /// content overflows beyond them. Respects `aidenReduceMotion`.
    func aidenHorizontalOverflowFade(width: CGFloat = 32) -> some View {
        modifier(AidenHorizontalOverflowFade(width: width))
    }
}

private struct AidenHorizontalOverflowFade: ViewModifier {
    let width: CGFloat
    @State private var overflow = Overflow()
    @Environment(\.aidenReduceMotion) private var reduceMotion

    struct Overflow: Equatable {
        var leading = false
        var trailing = false
    }

    func body(content: Content) -> some View {
        content
            .onScrollGeometryChange(for: Overflow.self) { geometry in
                let offset = geometry.contentOffset.x + geometry.contentInsets.leading
                let hidden = geometry.contentSize.width - geometry.containerSize.width
                return Overflow(leading: offset > 1, trailing: hidden - offset > 1)
            } action: { _, new in
                overflow = new
            }
            .mask {
                HStack(spacing: 0) {
                    LinearGradient(
                        colors: [.black.opacity(overflow.leading ? 0 : 1), .black],
                        startPoint: .leading,
                        endPoint: .trailing
                    )
                    .frame(width: width)
                    Color.black
                    LinearGradient(
                        colors: [.black, .black.opacity(overflow.trailing ? 0 : 1)],
                        startPoint: .leading,
                        endPoint: .trailing
                    )
                    .frame(width: width)
                }
                .animation(AidenMotion.fade.animation(reduceMotion: reduceMotion), value: overflow)
            }
    }
}

// MARK: - Zero-Network Link Opener & Context Actions

enum AidenLinkOpenOutcome: Equatable, Sendable {
    case blocked
    case openedUniversalLink
    case openedInSafari
    case failed
}

/// Zero-network link opener and action suite. Probes installed universal-link
/// handlers strictly for public web URLs, blocks `itms*` install schemes, and
/// never fetches remote metadata or favicons.
@MainActor
enum AidenLinkOpener {
    typealias SystemOpen = @MainActor (URL, [UIApplication.OpenExternalURLOptionsKey: Any]) async -> Bool

    static func open(
        _ url: URL,
        systemOpen: SystemOpen = { url, options in
            await UIApplication.shared.open(url, options: options)
        }
    ) async -> AidenLinkOpenOutcome {
        guard AidenLinkPolicy.isWebLink(url), !AidenLinkPolicy.isUnsafeScheme(url) else {
            return .blocked
        }
        if AidenLinkPolicy.allowsUniversalLinkProbe(url) {
            if await systemOpen(url, [.universalLinksOnly: true]) {
                return .openedUniversalLink
            }
        }
        return await systemOpen(url, [:]) ? .openedInSafari : .failed
    }

    static func openInSafari(
        _ url: URL,
        systemOpen: SystemOpen = { url, options in
            await UIApplication.shared.open(url, options: options)
        }
    ) async -> AidenLinkOpenOutcome {
        guard AidenLinkPolicy.isWebLink(url), !AidenLinkPolicy.isUnsafeScheme(url) else {
            return .blocked
        }
        return await systemOpen(url, [:]) ? .openedInSafari : .failed
    }

    static func handleOpenURL(_ url: URL) -> OpenURLAction.Result {
        guard !AidenLinkPolicy.isUnsafeScheme(url) else { return .discarded }
        guard AidenLinkPolicy.isWebLink(url) else { return .systemAction }
        Task { @MainActor in
            _ = await open(url)
        }
        return .handled
    }

    static func copyLink(_ url: URL, haptics: AidenHapticCenter? = nil) {
        guard AidenLinkPolicy.isWebLink(url) else { return }
        UIPasteboard.general.items = [[
            UTType.url.identifier: url,
            UTType.utf8PlainText.identifier: url.absoluteString,
        ]]
        haptics?.play(.selection)
    }

    static func shareLink(_ url: URL) {
        guard AidenLinkPolicy.isWebLink(url) else { return }
        presentShareSheet(items: [url])
    }

    static func presentShareSheet(items: [Any]) {
        guard !items.isEmpty,
              let window = UIApplication.shared.connectedScenes
                  .compactMap({ $0 as? UIWindowScene })
                  .first(where: { $0.activationState == .foregroundActive })?
                  .windows.first(where: \.isKeyWindow)
                  ?? UIApplication.shared.connectedScenes
                  .compactMap({ $0 as? UIWindowScene })
                  .flatMap(\.windows)
                  .first(where: \.isKeyWindow),
              var presenter = window.rootViewController
        else { return }
        while let presented = presenter.presentedViewController {
            presenter = presented
        }
        let sheet = UIActivityViewController(activityItems: items, applicationActivities: nil)
        if let popover = sheet.popoverPresentationController {
            popover.sourceView = window
            popover.sourceRect = CGRect(x: window.bounds.midX, y: window.bounds.midY, width: 1, height: 1)
        }
        presenter.present(sheet, animated: true)
    }

    static func perform(_ action: AidenLinkAction, url: URL, haptics: AidenHapticCenter? = nil) {
        switch action {
        case .openInSafari:
            Task { @MainActor in _ = await openInSafari(url) }
        case .copyLink:
            copyLink(url, haptics: haptics)
        case .share:
            shareLink(url)
        }
    }
}

extension View {
    /// Attaches zero-network link context actions (`Open in Safari`, `Copy Link`,
    /// `Share…`) when `url` is an allowed web link.
    func aidenLinkContextMenu(for url: URL) -> some View {
        contextMenu {
            AidenLinkContextMenuItems(url: url)
        }
    }
}

/// Reusable zero-network link context menu items (`Open in Safari`, `Copy Link`,
/// `Share…`) for any web URL. Renders nothing for blocked `itms*` or non-web URLs.
struct AidenLinkContextMenuItems: View {
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    let url: URL

    var body: some View {
        ForEach(AidenLinkPolicy.actions(for: url), id: \.self) { action in
            Button {
                AidenLinkOpener.perform(action, url: url, haptics: haptics)
            } label: {
                Label(action.title, systemImage: action.systemImage)
            }
        }
    }
}

private struct AidenMarkdownNoNetworkImageProvider: ImageProvider {
    func makeImage(url: URL?) -> some View {
        EmptyView()
    }
}

extension MarkdownUI.Theme {
    /// The text size stays 17 here on purpose. MarkdownUI scales whatever size the
    /// theme gives it with the reader's text size (a `@ScaledMetric` relative to
    /// `.body`), so handing it an already scaled size would scale it twice.
    ///
    /// A link is the theme's accent and always underlined: an ink accent sits
    /// close to the body text, so colour alone can't mark a link (WCAG 1.4.1).
    static func aidenChat(colorScheme: ColorScheme, palette: AidenPalette) -> MarkdownUI.Theme {
        MarkdownUI.Theme.gitHub
            .text {
                ForegroundColor(palette.foreground)
                BackgroundColor(nil)
                FontSize(AidenMarkdownMetrics.baseBodySize)
            }
            .link {
                ForegroundColor(palette.accent)
                UnderlineStyle(.single)
            }
            .code {
                FontFamilyVariant(.monospaced)
                FontSize(.em(AidenMarkdownMetrics.codeScale))
                BackgroundColor(AidenMarkdownMetrics.codeBackground(for: colorScheme))
            }
            .codeBlock { configuration in
                AidenCodeBlockView(
                    source: configuration.content,
                    language: AidenCodeBlockView.languageName(fromFenceInfo: configuration.language)
                )
            }
            .table { configuration in
                ScrollView(.horizontal, showsIndicators: false) {
                    configuration.label
                        .fixedSize(horizontal: true, vertical: false)
                }
                .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
                .aidenHorizontalOverflowFade()
                .markdownMargin(top: 0, bottom: AidenMarkdownChunkSpacing.blockBottom)
            }
    }
}

/// How big chat text is. Body text is 17 pt at the default text size and follows
/// the reader's text size from there, the way the system's body style does.
/// MarkdownUI scales its own text by itself, so `bodySize(for:)` is for what is
/// drawn outside it, such as the code block.
enum AidenMarkdownMetrics {
    static let baseBodySize: CGFloat = 17
    /// Code is drawn a little smaller than the text around it.
    static let codeScale: CGFloat = 0.85

    /// Looked up per render, so each text size is worked out once.
    private static let bodySizes: [DynamicTypeSize: CGFloat] = {
        let metrics = UIFontMetrics(forTextStyle: .body)
        return Dictionary(uniqueKeysWithValues: DynamicTypeSize.allCases.map { size in
            let traits = UITraitCollection(preferredContentSizeCategory: contentSizeCategory(for: size))
            return (size, metrics.scaledValue(for: baseBodySize, compatibleWith: traits))
        })
    }()

    static func bodySize(for size: DynamicTypeSize) -> CGFloat {
        bodySizes[size] ?? baseBodySize
    }

    static func codeBackground(for colorScheme: ColorScheme) -> Color {
        colorScheme == .dark
            ? Color(red: 0.08, green: 0.09, blue: 0.12)
            : Color(.tertiarySystemGroupedBackground)
    }

    private static func contentSizeCategory(for size: DynamicTypeSize) -> UIContentSizeCategory {
        switch size {
        case .xSmall: .extraSmall
        case .small: .small
        case .medium: .medium
        case .large: .large
        case .xLarge: .extraLarge
        case .xxLarge: .extraExtraLarge
        case .xxxLarge: .extraExtraExtraLarge
        case .accessibility1: .accessibilityMedium
        case .accessibility2: .accessibilityLarge
        case .accessibility3: .accessibilityExtraLarge
        case .accessibility4: .accessibilityExtraExtraLarge
        case .accessibility5: .accessibilityExtraExtraExtraLarge
        @unknown default: .large
        }
    }
}

/// Copies a code block and shows that it did for a moment. The moment is one
/// timer, and it is cancelled when the block leaves the screen, so no timer
/// outlives its row.
@MainActor
@Observable
final class AidenCodeCopyController {
    /// How long "Copied" shows. Short enough to be gone by the time the reader
    /// looks again, long enough to read.
    static let confirmationDuration: Duration = .milliseconds(1500)
    static let announcement = "Copied code"

    private(set) var isConfirming = false

    @ObservationIgnored private let write: @MainActor (String) -> Void
    @ObservationIgnored private let announce: @MainActor (String) -> Void
    @ObservationIgnored private let sleep: @MainActor (Duration) async throws -> Void
    @ObservationIgnored private var timer: Task<Void, Never>?

    nonisolated init(
        write: @escaping @MainActor (String) -> Void = { UIPasteboard.general.string = $0 },
        announce: @escaping @MainActor (String) -> Void = { AccessibilityNotification.Announcement($0).post() },
        sleep: @escaping @MainActor (Duration) async throws -> Void = { try await Task.sleep(for: $0) }
    ) {
        self.write = write
        self.announce = announce
        self.sleep = sleep
    }

    var hasPendingConfirmation: Bool { timer != nil }

    /// Copies `source` as it is now. Copying again while "Copied" shows starts the
    /// moment over, and the earlier timer cannot end the new one early.
    func copy(_ source: String) {
        write(source)
        timer?.cancel()
        isConfirming = true
        announce(Self.announcement)
        let sleep = sleep
        timer = Task { [weak self] in
            do { try await sleep(Self.confirmationDuration) } catch { return }
            guard let self, !Task.isCancelled else { return }
            self.isConfirming = false
            self.timer = nil
        }
    }

    /// The block left the screen: end the moment and drop the timer.
    func cancel() {
        timer?.cancel()
        timer = nil
        isConfirming = false
    }

    func waitForConfirmationToEnd() async {
        await timer?.value
    }
}

/// Non-observable incremental syntax-highlight cache held per `AidenCodeBlockView`
/// so streaming open code blocks reuse their highlighted prefix on every token.
private final class AidenCodeHighlightCache {
    private var reuse: AidenSyntaxHighlighter.ReuseState?
    private var lastSource: String?
    private var lastLanguage: String?
    private var lastPalette: AidenSyntaxPalette?
    private var lastAttributed: AttributedString?

    func attributedText(
        source: String,
        language: String?,
        palette: AidenPalette,
        colorScheme: ColorScheme,
        isOpen: Bool
    ) -> AttributedString {
        let syntaxPalette = AidenSyntaxPalette.cached(palette: palette, colorScheme: colorScheme)
        if lastSource == source, lastLanguage == language, lastPalette == syntaxPalette, let lastAttributed {
            return lastAttributed
        }
        let result = AidenSyntaxHighlighter.highlightIncremental(
            source,
            language: language,
            syntaxPalette: syntaxPalette,
            reusing: reuse
        )
        if isOpen, result.safePrefixUTF8Count > 0 {
            reuse = AidenSyntaxHighlighter.ReuseState(
                source: source,
                language: language,
                palette: syntaxPalette,
                safePrefixUTF8Count: result.safePrefixUTF8Count,
                safePrefixText: result.safePrefixText
            )
        } else if !isOpen {
            reuse = nil
        }
        lastSource = source
        lastLanguage = language
        lastPalette = syntaxPalette
        lastAttributed = result.text
        return result.text
    }
}

/// A fenced or indented code block with palette-aware 4.5:1 syntax highlighting,
/// horizontal overflow edge fades, a sticky header with language and Copy, and
/// a View button when it is a finished SVG.
struct AidenCodeBlockView: View {
    let source: String
    let language: String?
    /// The fence is still being written, so its source is not final.
    let isOpen: Bool

    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @State private var copy: AidenCodeCopyController
    @State private var highlightCache = AidenCodeHighlightCache()
    @State private var isShowingDrawing = false

    init(
        source: String,
        language: String?,
        isOpen: Bool = false,
        copyController: AidenCodeCopyController = AidenCodeCopyController()
    ) {
        self.source = source
        self.language = language
        self.isOpen = isOpen
        _copy = State(initialValue: copyController)
    }

    static let cornerRadius: CGFloat = AidenRadius.code

    /// The language word of a fence's info string: "swift" from `swift title="a"`.
    /// Anything that is not a plain language name (`{.numberLines}`) is dropped.
    static func languageName(fromFenceInfo info: String?) -> String? {
        guard let word = info?.split(whereSeparator: \.isWhitespace).first else { return nil }
        guard word.allSatisfy({ $0.isLetter || $0.isNumber || "+#-_.".contains($0) }), word.first != "." else { return nil }
        return String(word)
    }

    private var buttonLabel: String {
        if copy.isConfirming { return AidenCodeCopyController.announcement }
        return language.map { "Copy \($0) code" } ?? "Copy code"
    }

    var body: some View {
        let codeSize = AidenMarkdownMetrics.bodySize(for: dynamicTypeSize) * AidenMarkdownMetrics.codeScale
        let highlighted = highlightCache.attributedText(
            source: source,
            language: language,
            palette: palette,
            colorScheme: colorScheme,
            isOpen: isOpen
        )
        VStack(alignment: .leading, spacing: 0) {
            header
            ScrollView(.horizontal) {
                Text(highlighted)
                    .font(.system(size: codeSize, design: .monospaced))
                    .foregroundStyle(palette.foreground)
                    .lineSpacing(codeSize * 0.225)
                    .fixedSize(horizontal: true, vertical: true)
                    .padding(.horizontal, 12)
                    .padding(.bottom, 12)
            }
            .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
            .aidenHorizontalOverflowFade()
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(AidenMarkdownMetrics.codeBackground(for: colorScheme))
        .clipShape(RoundedRectangle(cornerRadius: Self.cornerRadius, style: .continuous))
        .markdownMargin(top: 0, bottom: AidenMarkdownChunkSpacing.blockBottom)
        .onDisappear { copy.cancel() }
    }

    private var header: some View {
        HStack(spacing: 8) {
            if let language {
                // `.secondary` reads under 4.5:1 on the code background.
                Text(verbatim: language)
                    .font(.caption.weight(.medium))
                    .foregroundStyle(palette.foreground)
                    .lineLimit(1)
                    .padding(.leading, 12)
            }
            Spacer(minLength: 8)
            if AidenSVGPreview.offersView(language: language, source: source, isOpen: isOpen) {
                Button {
                    isShowingDrawing = true
                } label: {
                    HStack(spacing: 4) {
                        Image(systemName: "eye")
                        Text("View")
                    }
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(palette.foreground)
                    .padding(.horizontal, 12)
                    .frame(minWidth: 44, minHeight: 44)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("View drawing")
                .sheet(isPresented: $isShowingDrawing) {
                    AidenSVGDrawingSheet(source: source)
                }
            }
            Button {
                copy.copy(source)
            } label: {
                HStack(spacing: 4) {
                    Image(systemName: copy.isConfirming ? "checkmark" : "doc.on.doc")
                        .contentTransition(reduceMotion ? .identity : .symbolEffect(.replace))
                    Text(copy.isConfirming ? "Copied" : "Copy")
                }
                .font(.caption.weight(.semibold))
                .foregroundStyle(palette.foreground)
                .padding(.horizontal, 12)
                .frame(minWidth: 44, minHeight: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(source.isEmpty)
            .aidenAnimation(.fade, value: copy.isConfirming)
            .accessibilityLabel(buttonLabel)
        }
        .frame(minHeight: 44)
    }
}
