import Foundation
import MarkdownUI
import os
import SwiftUI

/// Splits Markdown into independently parseable chunks at blank-line block
/// boundaries, so a growing (streamed) document can reuse the parse of every
/// settled chunk and re-parse only the open tail.
///
/// A split is made only where CommonMark guarantees every open block has
/// closed: after a blank line outside a fenced code block, before a complete
/// line that starts at column 0 and cannot continue a list. Documents with
/// constructs whose meaning crosses blank lines (link reference or footnote
/// definitions, and HTML blocks that ignore blank lines) are never split.
enum AidenMarkdownBlockSplitter {
    struct Split: Equatable {
        var settled: [Substring]
        var tail: Substring
    }

    static func split(_ text: String) -> Split {
        guard allowsSplitting(text) else { return Split(settled: [], tail: text[...]) }
        let utf8 = text.utf8
        var settled: [Substring] = []
        var chunkStart = text.startIndex
        var lineStart = text.startIndex
        var previousLineWasBlank = false
        var openFence: Fence?

        while let newline = utf8[lineStart...].firstIndex(of: 0x0A) {
            var lineEnd = newline
            if lineEnd > lineStart, utf8[utf8.index(before: lineEnd)] == 0x0D {
                lineEnd = utf8.index(before: lineEnd)
            }
            let line = utf8[lineStart..<lineEnd]
            let isBlank = line.allSatisfy { $0 == 0x20 || $0 == 0x09 }

            if openFence == nil,
               previousLineWasBlank,
               lineStart > chunkStart,
               startsIndependentBlock(line) {
                settled.append(text[chunkStart..<lineStart])
                chunkStart = lineStart
            }

            if let fence = openFence {
                if fence.isClosed(by: line) { openFence = nil }
            } else {
                openFence = Fence(opening: line)
            }
            previousLineWasBlank = isBlank
            lineStart = utf8.index(after: newline)
        }
        return Split(settled: settled, tail: text[chunkStart...])
    }

    private static func allowsSplitting(_ text: String) -> Bool {
        // HTML block types 1-5 (comments, CDATA, declarations, processing
        // instructions, and raw pre/script/style/textarea) continue across
        // blank lines. Rare in model output, so any occurrence opts out.
        let utf8 = text.utf8
        if containsBlankLineSpanningHTML(utf8) { return false }
        // Reference and footnote definitions apply to the whole document.
        var lineStart = utf8.startIndex
        while lineStart < utf8.endIndex {
            let lineEnd = utf8[lineStart...].firstIndex(of: 0x0A) ?? utf8.endIndex
            if looksLikeDefinition(utf8[lineStart..<lineEnd]) { return false }
            lineStart = lineEnd == utf8.endIndex ? lineEnd : utf8.index(after: lineEnd)
        }
        return true
    }

    private static let blankLineSpanningHTMLTags: [[UInt8]] = ["pre", "script", "style", "textarea"].map { Array($0.utf8) }

    /// True when the text contains `<!`, `<?`, or one of the raw HTML tag
    /// openers, matching the tag name ASCII case-insensitively as CommonMark
    /// does. Scans bytes in place instead of lowercasing the whole reply.
    private static func containsBlankLineSpanningHTML(_ utf8: String.UTF8View) -> Bool {
        var searchStart = utf8.startIndex
        while let open = utf8[searchStart...].firstIndex(of: 0x3C /* < */) {
            let next = utf8.index(after: open)
            guard next < utf8.endIndex else { return false }
            let marker = utf8[next]
            if marker == 0x21 /* ! */ || marker == 0x3F /* ? */ { return true }
            for tag in blankLineSpanningHTMLTags where hasASCIICaseInsensitivePrefix(utf8[next...], tag) {
                return true
            }
            searchStart = next
        }
        return false
    }

    private static func hasASCIICaseInsensitivePrefix(_ bytes: Substring.UTF8View, _ lowercasePrefix: [UInt8]) -> Bool {
        var index = bytes.startIndex
        for expected in lowercasePrefix {
            guard index < bytes.endIndex else { return false }
            let byte = bytes[index]
            let lowered = (0x41...0x5A).contains(byte) ? byte | 0x20 : byte
            guard lowered == expected else { return false }
            index = bytes.index(after: index)
        }
        return true
    }

    private static func looksLikeDefinition(_ line: Substring.UTF8View) -> Bool {
        var index = line.startIndex
        var indent = 0
        while index < line.endIndex, line[index] == 0x20, indent < 4 {
            indent += 1
            index = line.index(after: index)
        }
        guard indent <= 3, index < line.endIndex, line[index] == 0x5B /* [ */ else { return false }
        guard let close = line[index...].firstIndex(of: 0x5D /* ] */) else { return false }
        let afterClose = line.index(after: close)
        return afterClose < line.endIndex && line[afterClose] == 0x3A /* : */
    }

    /// True when a complete line, following a blank line, cannot belong to any
    /// block opened before that blank line.
    private static func startsIndependentBlock(_ line: Substring.UTF8View) -> Bool {
        guard let first = line.first, first != 0x20, first != 0x09 else { return false }
        return !startsListItem(line)
    }

    private static func startsListItem(_ line: Substring.UTF8View) -> Bool {
        var bytes = line.makeIterator()
        guard let first = bytes.next() else { return false }
        func isMarkerTerminator(_ byte: UInt8?) -> Bool {
            byte == nil || byte == 0x20 || byte == 0x09 || byte == 0x0D
        }
        if first == 0x2D || first == 0x2A || first == 0x2B { // - * +
            return isMarkerTerminator(bytes.next())
        }
        guard (0x30...0x39).contains(first) else { return false }
        var digits = 1
        while let byte = bytes.next() {
            if (0x30...0x39).contains(byte) {
                digits += 1
                if digits > 9 { return false }
                continue
            }
            guard byte == 0x2E || byte == 0x29 else { return false } // . )
            return isMarkerTerminator(bytes.next())
        }
        return false
    }

    fileprivate struct Fence {
        let marker: UInt8
        let length: Int

        /// Recognizes a fenced code opener: up to three spaces, then at least
        /// three backticks or tildes (a backtick info string has no backticks).
        init?(opening line: Substring.UTF8View) {
            guard let (marker, length, rest) = Self.run(in: line) else { return nil }
            if marker == 0x60, rest.contains(0x60) { return nil }
            self.marker = marker
            self.length = length
        }

        func isClosed(by line: Substring.UTF8View) -> Bool {
            guard let (marker, length, rest) = Self.run(in: line) else { return false }
            return marker == self.marker
                && length >= self.length
                && rest.allSatisfy { $0 == 0x20 || $0 == 0x09 }
        }

        private static func run(
            in line: Substring.UTF8View
        ) -> (marker: UInt8, length: Int, rest: Substring.UTF8View.SubSequence)? {
            var index = line.startIndex
            var indent = 0
            while index < line.endIndex, line[index] == 0x20 {
                indent += 1
                if indent > 3 { return nil }
                index = line.index(after: index)
            }
            guard index < line.endIndex else { return nil }
            let marker = line[index]
            guard marker == 0x60 || marker == 0x7E else { return nil } // ` ~
            var length = 0
            while index < line.endIndex, line[index] == marker {
                length += 1
                index = line.index(after: index)
            }
            guard length >= 3 else { return nil }
            return (marker, length, line[index...])
        }
    }
}

/// Parses Markdown for display, reusing the parsed blocks of settled chunks.
///
/// Streaming previously re-parsed the whole accumulated reply on every token
/// (quadratic in reply length). With chunk reuse, each update parses only the
/// open tail; settled transcript messages become dictionary lookups on
/// re-render. The cache is bounded by entry count and retained characters.
@MainActor
final class AidenMarkdownContentCache {
    static let shared = AidenMarkdownContentCache()

    private struct Entry {
        let content: MarkdownContent
        var lastAccess: UInt64
    }

    private let maximumEntries: Int
    private let maximumCharacters: Int
    private var entries: [String: Entry] = [:]
    private var retainedCharacters = 0
    private var accessClock: UInt64 = 0

    /// Characters handed to the Markdown parser, for measuring reuse.
    private(set) var parsedCharacterCount = 0

    init(maximumEntries: Int = 512, maximumCharacters: Int = 400_000) {
        self.maximumEntries = maximumEntries
        self.maximumCharacters = maximumCharacters
    }

    var entryCount: Int { entries.count }

    func content(for markdown: String) -> MarkdownContent {
        let split = AidenMarkdownBlockSplitter.split(markdown)
        guard !split.settled.isEmpty else { return parse(markdown) }
        var chunks = split.settled.map { cachedContent(for: String($0)) }
        if !split.tail.isEmpty {
            chunks.append(parse(String(split.tail)))
        }
        return MarkdownContent {
            for chunk in chunks { chunk }
        }
    }

    /// The reply as independently rendered chunks: every settled chunk (parse
    /// reused from the cache) followed by the open tail. A chunk keeps its
    /// index as it grows and seals, so a view keyed by index keeps its
    /// identity and only the tail's view sees new text while a reply streams.
    ///
    /// With `streaming`, the open tail is drawn through
    /// `AidenStreamingMarkdownTail.displayText`, so a half-received marker
    /// never flashes as raw syntax. Sealed chunks are never altered.
    ///
    /// Without `streaming` the reply is finished, so its tail (or its only
    /// block) is cached like a sealed chunk. A streaming tail changes on every
    /// token and is parsed fresh, so it never churns the cache.
    func chunks(for markdown: String, streaming: Bool = false) -> [AidenMarkdownChunk] {
        let split = AidenMarkdownBlockSplitter.split(markdown)
        guard !split.settled.isEmpty else {
            let text = streaming ? AidenStreamingMarkdownTail.displayText(markdown) : markdown
            let openCode = streaming ? AidenStreamingMarkdownTail.openCodeBlock(in: text) : nil
            let rendered = openCode == nil
                ? AidenMarkdownBareURLCleaner.clean(text, preservesTrailingOpenURL: streaming)
                : text
            return [AidenMarkdownChunk(
                index: 0,
                text: text,
                content: streaming ? parse(rendered) : cachedContent(for: rendered),
                leadingGap: 0,
                openCode: openCode
            )]
        }
        var pieces = split.settled.map { (text: String($0), sealed: true) }
        if !split.tail.isEmpty {
            let tail = String(split.tail)
            pieces.append((streaming ? AidenStreamingMarkdownTail.displayText(tail) : tail, false))
        }
        var chunks: [AidenMarkdownChunk] = []
        chunks.reserveCapacity(pieces.count)
        for (index, piece) in pieces.enumerated() {
            let gap = index == 0
                ? 0
                : AidenMarkdownChunkSpacing.gap(after: pieces[index - 1].text, before: piece.text)
            let openCode = streaming && !piece.sealed
                ? AidenStreamingMarkdownTail.openCodeBlock(in: piece.text)
                : nil
            let rendered = openCode == nil
                ? AidenMarkdownBareURLCleaner.clean(
                    piece.text,
                    preservesTrailingOpenURL: streaming && !piece.sealed
                )
                : piece.text
            chunks.append(AidenMarkdownChunk(
                index: index,
                text: piece.text,
                content: piece.sealed || !streaming ? cachedContent(for: rendered) : parse(rendered),
                leadingGap: gap,
                // Only the open tail is looked at, so sealed chunks cost nothing extra.
                openCode: openCode
            ))
        }
        return chunks
    }

    func removeAll() {
        entries.removeAll()
        retainedCharacters = 0
    }

    private func parse(_ markdown: String) -> MarkdownContent {
        parsedCharacterCount += markdown.utf8.count
        return MarkdownContent(markdown)
    }

    private func cachedContent(for chunk: String) -> MarkdownContent {
        accessClock &+= 1
        if var entry = entries[chunk] {
            entry.lastAccess = accessClock
            entries[chunk] = entry
            return entry.content
        }
        let content = parse(chunk)
        // A single chunk larger than the whole budget is parsed but not kept.
        guard chunk.utf8.count <= maximumCharacters else { return content }
        entries[chunk] = Entry(content: content, lastAccess: accessClock)
        retainedCharacters += chunk.utf8.count
        evictIfNeeded()
        return content
    }

    private func evictIfNeeded() {
        guard entries.count > maximumEntries || retainedCharacters > maximumCharacters else { return }
        // Evict least recently used chunks down to 3/4 of each budget so a
        // burst of new chunks does not rescan the table on every insert.
        let entryTarget = maximumEntries * 3 / 4
        let characterTarget = maximumCharacters * 3 / 4
        let oldestFirst = entries.sorted { $0.value.lastAccess < $1.value.lastAccess }
        for (key, _) in oldestFirst {
            guard entries.count > entryTarget || retainedCharacters > characterTarget else { break }
            entries.removeValue(forKey: key)
            retainedCharacters -= key.utf8.count
        }
    }
}

/// One independently parsed piece of a reply. `leadingGap` is the space the
/// single-document layout would put between this chunk and the previous one.
struct AidenMarkdownChunk {
    let index: Int
    let text: String
    let content: MarkdownContent
    let leadingGap: CGFloat
    /// Set only for a streaming tail that is one fenced code block still being
    /// written. It is drawn as a code block directly, because a block drawn through
    /// Markdown gets a new identity on every token and loses its copy button's state.
    var openCode: AidenStreamingMarkdownTail.OpenCodeBlock? = nil
}

/// Which chunks of a streaming reply fade in. Only a chunk whose text starts
/// at or after the end of what the previous render showed is new: a block
/// usually seals only after its first line was already visible in the tail,
/// and that text must not flash when it moves into its own chunk. The first
/// render fades nothing.
enum AidenMarkdownChunkReveal {
    static func newChunkIndices(
        _ chunks: [AidenMarkdownChunk],
        previouslyRenderedUTF8Count previous: Int?
    ) -> Set<Int> {
        guard let previous else { return [] }
        var start = 0
        var indices: Set<Int> = []
        for chunk in chunks {
            if start >= previous { indices.insert(chunk.index) }
            start += chunk.text.utf8.count
        }
        return indices
    }
}

/// The gap between two rendered chunks, matching what MarkdownUI's block
/// sequence would draw between the same blocks in one document: the larger of
/// the previous block's bottom margin and the next block's top margin, where a
/// block's margin is the largest of the blocks it contains. Values mirror the
/// chat theme, MarkdownUI's GitHub theme: every block but a thematic break
/// ends with a 16pt margin. The chat view's paragraph style sits outside
/// `.markdownTheme`, so the theme's 16pt paragraph margin is the one drawn.
enum AidenMarkdownChunkSpacing {
    static let paragraphBottom: CGFloat = 16
    static let blockBottom: CGFloat = 16
    static let headingTop: CGFloat = 24
    static let thematicBreak: CGFloat = 24

    static func gap(after previous: String, before next: String) -> CGFloat {
        max(bottomMargin(ofLastBlockIn: previous), topMargin(ofFirstBlockIn: next))
    }

    static func topMargin(ofFirstBlockIn chunk: String) -> CGFloat {
        let lines = nonBlankLeadingLines(of: chunk)
        guard let first = lines.first else { return 0 }
        if isThematicBreak(first) || isATXHeading(first) { return headingTop }
        // Don't treat a line as a Setext underline if the first line opens a
        // fenced code block (e.g., ```yaml\n--- should not be a heading).
        if lines.count > 1, AidenMarkdownBlockSplitter.Fence(opening: lines[0].utf8) == nil,
           isSetextUnderline(lines[1]) { return headingTop }
        if first.hasPrefix(">") {
            for line in lines where line.hasPrefix(">") {
                let quoted = stripQuoteMarkers(line)
                if isATXHeading(quoted) || isThematicBreak(quoted) { return headingTop }
            }
        }
        return 0
    }

    static func bottomMargin(ofLastBlockIn chunk: String) -> CGFloat {
        let lines = chunk.split(separator: "\n", omittingEmptySubsequences: false)
            .map { $0.hasSuffix("\r") ? $0.dropLast() : $0 }
        guard let lastIndex = lines.lastIndex(where: { !isBlank($0) }) else { return 0 }
        // The last top-level block starts at the latest unindented line that
        // follows a blank line (or the chunk start).
        var start = lastIndex
        while start > 0 {
            let line = lines[start]
            if !isBlank(line), !line.hasPrefix(" "), !line.hasPrefix("\t"), isBlank(lines[start - 1]) { break }
            start -= 1
        }
        let block = lines[start...lastIndex].filter { !isBlank($0) }
        if block.count == 1 {
            let line = block[0]
            if isThematicBreak(line) { return thematicBreak }
            // Quoted thematic breaks inherit the child's margin (24pt), not the
            // block default (16pt), like topMargin does for quoted blocks.
            if line.hasPrefix(">") {
                let quoted = stripQuoteMarkers(line)
                if isThematicBreak(quoted) { return thematicBreak }
            }
        }
        return blockBottom
    }

    private static func nonBlankLeadingLines(of chunk: String) -> [Substring] {
        var result: [Substring] = []
        for line in chunk.split(separator: "\n", omittingEmptySubsequences: false) {
            let trimmed = line.hasSuffix("\r") ? line.dropLast() : line
            if isBlank(trimmed) { break }
            result.append(trimmed)
        }
        return result
    }

    private static func isBlank(_ line: Substring) -> Bool {
        line.allSatisfy { $0 == " " || $0 == "\t" }
    }

    private static func stripQuoteMarkers(_ line: Substring) -> Substring {
        var rest = line.drop { $0 == " " }
        while rest.hasPrefix(">") {
            rest = rest.dropFirst().drop { $0 == " " }
        }
        return rest
    }

    private static func isATXHeading(_ line: Substring) -> Bool {
        let content = line.drop { $0 == " " }
        guard line.count - content.count <= 3 else { return false }
        let hashes = content.prefix { $0 == "#" }.count
        guard (1...6).contains(hashes) else { return false }
        let after = content.dropFirst(hashes)
        return after.isEmpty || after.first == " " || after.first == "\t"
    }

    private static func isThematicBreak(_ line: Substring) -> Bool {
        let content = line.filter { $0 != " " && $0 != "\t" }
        guard content.count >= 3, let marker = content.first, "-*_".contains(marker) else { return false }
        return content.allSatisfy { $0 == marker } && line.prefix { $0 == " " }.count <= 3
    }

    private static func isSetextUnderline(_ line: Substring) -> Bool {
        let content = line.drop { $0 == " " }
        guard line.count - content.count <= 3, let marker = content.first, marker == "=" || marker == "-" else {
            return false
        }
        let run = content.prefix { $0 == marker }
        return content.dropFirst(run.count).allSatisfy { $0 == " " || $0 == "\t" }
    }
}

/// Display-only repair of a streaming reply's open tail, so Markdown that has
/// only half arrived never flashes as raw syntax and then snaps into place:
///
/// - A last, unfinished line that is only a block marker (`-`, `1.`, `#`,
///   `>`, `|`, `---`) is hidden until its content arrives. Under a paragraph
///   a lone `-` or `=` would otherwise turn that paragraph into a heading for
///   a tick.
/// - A link whose destination is still arriving (`[label](https://exa`)
///   shows as its label.
/// - Inline code, `**strong**`, `*emphasis*` and `~~strike~~` opened on the
///   line being written are closed, or dropped when nothing follows them
///   yet. Spans may still close on a later line of the same block (not in a
///   new heading, list item or quote); an opener left unmatched on a
///   finished line is literal and drawn as written.
///
/// Only the last paragraph is examined, and nothing inside an open fenced
/// code block, an indented code line or an inline code span changes (CommonMark already draws it as code). `_` emphasis is
/// left alone because intraword underscores (`snake_case`) are not emphasis.
/// The settled reply is always drawn from the real text.
enum AidenStreamingMarkdownTail {
    /// A code block whose closing fence has not arrived.
    struct OpenCodeBlock: Equatable {
        /// The info string after the opening fence (`swift` in "```swift"), if any.
        let info: String?
        /// The code that has arrived, as the block would show it: no fences, and no
        /// newline after the last line.
        let code: String
    }

    /// The tail as an open code block, when the tail starts with a fence and the
    /// fence has not closed. Nil for anything else, so only a block being written
    /// is treated differently.
    static func openCodeBlock(in tail: String) -> OpenCodeBlock? {
        var lines = tail.split(separator: "\n", omittingEmptySubsequences: false)
            .map { $0.hasSuffix("\r") ? $0.dropLast() : $0 }
        guard !lines.isEmpty else { return nil }
        let opener = lines.removeFirst()
        guard let fence = AidenMarkdownBlockSplitter.Fence(opening: opener.utf8) else { return nil }
        for line in lines where fence.isClosed(by: line.utf8) { return nil }
        // A newline after the last line that arrived is not part of the code.
        if lines.last?.isEmpty == true { lines.removeLast() }

        // An indented fence takes that much indentation off the code.
        let indent = opener.prefix(while: { $0 == " " }).count
        let code = lines.map { line -> Substring in
            var line = line
            var removable = indent
            while removable > 0, line.first == " " {
                line = line.dropFirst()
                removable -= 1
            }
            return line
        }.joined(separator: "\n")

        let info = opener.drop(while: { $0 == " " }).drop(while: { $0 == "`" || $0 == "~" })
            .trimmingCharacters(in: .whitespaces)
        return OpenCodeBlock(info: info.isEmpty ? nil : info, code: code)
    }

    static func displayText(_ tail: String) -> String {
        guard !tail.isEmpty else { return tail }
        let lines = tail.split(separator: "\n", omittingEmptySubsequences: false)
        var openFence: AidenMarkdownBlockSplitter.Fence?
        var paragraphStart = 0
        for (index, rawLine) in lines.enumerated() {
            let line = rawLine.hasSuffix("\r") ? rawLine.dropLast() : rawLine
            if let fence = openFence {
                if fence.isClosed(by: line.utf8) {
                    openFence = nil
                    paragraphStart = index + 1
                }
                continue
            }
            if let fence = AidenMarkdownBlockSplitter.Fence(opening: line.utf8) {
                openFence = fence
                continue
            }
            if line.allSatisfy({ $0 == " " || $0 == "\t" }) { paragraphStart = index + 1 }
        }
        guard openFence == nil else { return tail }
        // Four spaces or a tab may start an indented code block (or continue
        // a list item); its text is literal, so leave it as written.
        if let last = lines.last, last.hasPrefix("    ") || last.hasPrefix("\t") { return tail }

        var lineCount = lines.count
        if let last = lines.last, isLoneBlockMarker(last) {
            lineCount -= 1
        }
        guard paragraphStart < lineCount else {
            let kept = lines[..<lineCount].joined(separator: "\n")
            return lineCount < lines.count && lineCount > 0 ? kept + "\n" : kept
        }
        let prefix = lines[..<paragraphStart].map { $0 + "\n" }.joined()
        let paragraph = lines[paragraphStart..<lineCount].joined(separator: "\n")
        let repaired = repairInline(paragraph)
        let droppedLine = lineCount < lines.count
        return prefix + repaired + (droppedLine && !repaired.isEmpty ? "\n" : "")
    }

    /// An unfinished line holding only a block marker and spaces.
    static func isLoneBlockMarker(_ line: Substring) -> Bool {
        let content = line.filter { $0 != " " && $0 != "\t" && $0 != "\r" }
        guard !content.isEmpty else { return false }
        if content.allSatisfy({ "-=*_#>+|~`".contains($0) }) { return true }
        // An ordered-list marker: up to nine digits, then `.` or `)`.
        guard let last = content.last, last == "." || last == ")" else { return false }
        let digits = content.dropLast()
        return !digits.isEmpty && digits.count <= 9 && digits.allSatisfy(\.isASCII) && digits.allSatisfy(\.isNumber)
    }

    private enum Marker: Equatable {
        case code(Int)
        case strong
        case emphasis
        case strike

        var text: String {
            switch self {
            case .code(let length): return String(repeating: "`", count: length)
            case .strong: return "**"
            case .emphasis: return "*"
            case .strike: return "~~"
            }
        }
    }

    private static func repairInline(_ paragraph: String) -> String {
        var text = Array(paragraph)
        if let label = openLinkLabel(in: text) {
            text = Array(text[..<label.start]) + Array(label.text)
        }
        // Open markers, innermost last, with the offset each one starts at.
        var open: [(marker: Marker, offset: Int)] = []
        var index = 0
        var lineStart = true
        var currentLineStart = 0
        var deepestQuote = 0
        while index < text.count {
            let character = text[index]
            if character == "\n" {
                // Spans may close on a later line of the same block, so `open`
                // carries over, but never into a new heading or list item.
                if isBlockBoundary(text, lineStart: currentLineStart, newline: index, deepestQuote: &deepestQuote) {
                    open.removeAll()
                }
                lineStart = true
                index += 1
                currentLineStart = index
                continue
            }
            if case .code(let length)? = open.last?.marker {
                if character == "`" {
                    let run = runLength(of: "`", in: text, from: index)
                    if run == length { open.removeLast() }
                    index += run
                } else {
                    index += 1
                }
                lineStart = false
                continue
            }
            switch character {
            case "\\":
                index += 2
            case "`":
                let run = runLength(of: "`", in: text, from: index)
                open.append((.code(run), index))
                index += run
            case "*":
                let run = runLength(of: "*", in: text, from: index)
                let next = index + run < text.count ? text[index + run] : nil
                if lineStart, run == 1, next == " " || next == "\t" {
                    // A bullet, not emphasis.
                    index += run
                    break
                }
                let previous = index > 0 ? text[index - 1] : nil
                if run >= 2 { toggle(.strong, at: index, previous: previous, next: next, in: &open) }
                if run == 1 || run >= 3 {
                    toggle(.emphasis, at: run >= 3 ? index + 2 : index, previous: previous, next: next, in: &open)
                }
                index += run
            case "~":
                let run = runLength(of: "~", in: text, from: index)
                if run == 2 {
                    let previous = index > 0 ? text[index - 1] : nil
                    let next = index + run < text.count ? text[index + run] : nil
                    toggle(.strike, at: index, previous: previous, next: next, in: &open)
                }
                index += run
            default:
                index += 1
            }
            if character != " " && character != "\t" { lineStart = false }
        }
        // Only the line being written is repaired. An opener left unmatched on
        // a finished line is literal text and stays as written; openers are
        // stacked in order, so those are the ones left once the last line's
        // are handled.
        let lastLineStart = (text.lastIndex(of: "\n") ?? -1) + 1
        var closers = ""
        while let entry = open.popLast(), entry.offset >= lastLineStart {
            let marker = entry.marker
            let offset = entry.offset
            let rest = text[(offset + marker.text.count)...]
            if rest.allSatisfy(\.isWhitespace) {
                // Nothing follows the opener yet: hide it.
                text.removeSubrange(offset...)
            } else {
                closers += marker.text
            }
        }
        guard !closers.isEmpty else { return String(text) }
        while let last = text.last, last.isWhitespace { text.removeLast() }
        return String(text) + closers
    }

    /// Opens a marker, or closes the innermost matching one. A closer must
    /// follow non-whitespace; an opener must precede non-whitespace (or the
    /// end, where it is hidden).
    private static func toggle(
        _ marker: Marker,
        at offset: Int,
        previous: Character?,
        next: Character?,
        in open: inout [(marker: Marker, offset: Int)]
    ) {
        if let match = open.lastIndex(where: { $0.marker == marker }),
           let previous, !previous.isWhitespace {
            open.removeSubrange(match...)
            return
        }
        if next == nil || next?.isWhitespace == false {
            open.append((marker, offset))
        }
    }

    /// Whether `index` falls inside an inline code span (open or closed). A
    /// span opens and closes with backtick runs of equal length.
    private static func isInsideCodeSpan(_ text: [Character], at index: Int) -> Bool {
        var openRun: Int?
        var position = 0
        var lineStart = 0
        var deepestQuote = 0
        while position < index {
            if text[position] == "\n" {
                if isBlockBoundary(text, lineStart: lineStart, newline: position, deepestQuote: &deepestQuote) {
                    openRun = nil
                }
                position += 1
                lineStart = position
                continue
            }
            guard text[position] == "`" else {
                position += 1
                continue
            }
            let run = runLength(of: "`", in: text, from: position)
            if openRun == nil {
                openRun = run
            } else if openRun == run {
                openRun = nil
            }
            position += run
        }
        return openRun != nil
    }

    /// Whether the newline at `newline` ends a block, so inline spans never
    /// continue across it. Quote markers are looked through: the line before
    /// (from `lineStart`) being a heading, the line after starting a heading,
    /// list item or quote deeper than any in the block so far, or a blank
    /// (possibly quoted) line on either side ends the block. An ordered item
    /// numbered other than 1 interrupts only another list item, and a line
    /// with fewer quote markers that starts no block continues the quoted
    /// paragraph lazily (its markers may resume).
    /// `deepestQuote` carries the block's deepest quote between calls.
    private static func isBlockBoundary(
        _ text: [Character],
        lineStart: Int,
        newline: Int,
        deepestQuote: inout Int
    ) -> Bool {
        let previous = quoteContent(text, at: lineStart)
        let next = quoteContent(text, at: newline + 1)
        deepestQuote = max(deepestQuote, previous.depth)
        let boundary: Bool
        if next.depth > deepestQuote || isBlank(text, at: previous.start) || isBlank(text, at: next.start) ||
            startsHeading(text, at: previous.start) ||
            startsHeading(text, at: next.start) || startsBullet(text, at: next.start) {
            boundary = true
        } else if let number = orderedListNumber(text, at: next.start) {
            boundary = number == 1 || startsBullet(text, at: previous.start) ||
                orderedListNumber(text, at: previous.start) != nil
        } else {
            boundary = false
        }
        if boundary { deepestQuote = 0 }
        return boundary
    }

    /// Whether the line from `start` holds only spaces: a quoted blank line
    /// (`>`) ends the quoted paragraph.
    private static func isBlank(_ text: [Character], at start: Int) -> Bool {
        var position = start
        while position < text.count, text[position] != "\n" {
            guard text[position] == " " || text[position] == "\t" || text[position] == "\r" else { return false }
            position += 1
        }
        return true
    }

    /// How many block quote markers open the line at `start`, and where the
    /// quoted content starts.
    private static func quoteContent(_ text: [Character], at start: Int) -> (depth: Int, start: Int) {
        var depth = 0
        var lineStart = start
        while let position = contentStart(text, at: lineStart), position < text.count, text[position] == ">" {
            depth += 1
            lineStart = position + 1
            if lineStart < text.count, text[lineStart] == " " { lineStart += 1 }
        }
        return (depth, lineStart)
    }

    /// The position after up to three leading spaces, or nil when the line is
    /// indented further (indented code or a list continuation).
    private static func contentStart(_ text: [Character], at start: Int) -> Int? {
        var position = start
        while position < text.count, text[position] == " ", position - start < 4 { position += 1 }
        return position - start < 4 ? position : nil
    }

    private static func isSpaceOrLineEnd(_ text: [Character], at position: Int) -> Bool {
        position >= text.count || text[position] == " " || text[position] == "\t" || text[position] == "\n"
    }

    /// An ATX heading: one to six `#`, then a space or the line's end.
    private static func startsHeading(_ text: [Character], at start: Int) -> Bool {
        guard let position = contentStart(text, at: start) else { return false }
        let run = runLength(of: "#", in: text, from: position)
        return (1...6).contains(run) && isSpaceOrLineEnd(text, at: position + run)
    }

    /// A `-`, `*` or `+` bullet list item.
    private static func startsBullet(_ text: [Character], at start: Int) -> Bool {
        guard let position = contentStart(text, at: start), position < text.count,
              "-*+".contains(text[position]) else { return false }
        return isSpaceOrLineEnd(text, at: position + 1)
    }

    /// The number of an ordered list item (`2.` or `2)`), or nil.
    private static func orderedListNumber(_ text: [Character], at start: Int) -> Int? {
        guard let position = contentStart(text, at: start) else { return nil }
        var end = position
        while end < text.count, end - position < 9, text[end].isASCII, text[end].isNumber { end += 1 }
        guard end > position, end < text.count, text[end] == "." || text[end] == ")",
              isSpaceOrLineEnd(text, at: end + 1) else { return nil }
        return Int(String(text[position..<end]))
    }

    private static func runLength(of character: Character, in text: [Character], from start: Int) -> Int {
        var end = start
        while end < text.count, text[end] == character { end += 1 }
        return end - start
    }

    /// `[label](destination` with no closing `)` yet, outside inline code:
    /// where the link starts and what to show for it (its label; nothing for
    /// an image).
    private static func openLinkLabel(in text: [Character]) -> (start: Int, text: String)? {
        guard let open = text.lastIndex(of: "["),
              let close = text[open...].firstIndex(of: "]"),
              close + 1 < text.count, text[close + 1] == "(",
              !text[(close + 1)...].contains(")") else { return nil }
        guard !isInsideCodeSpan(text, at: open) else { return nil }
        if open > 0, text[open - 1] == "!" { return (open - 1, "") }
        return (open, String(text[(open + 1)..<close]))
    }
}

// MARK: - Per-Delta Streaming Reveal Tracking

/// One newly arrived delta inside a streaming prose tail, fading in over
/// `duration` (0.18s, matching `AidenMotion.fade`).
struct AidenStreamingTextArrival: Equatable, Sendable {
    /// Character offset in the block where this delta begins.
    var offset: Int
    var time: TimeInterval
    var duration: TimeInterval = AidenMarkdownChunkReveal.deltaFadeDuration
}

extension AidenMarkdownChunkReveal {
    static let deltaFadeDuration: TimeInterval = 0.18
}

/// Tracks incremental character arrivals inside the active streaming tail chunk
/// so only newly arrived deltas fade in while earlier text stays steady.
/// Held in `@State` (non-observed) so recording a render never causes a loop.
final class AidenStreamingDeltaTracker {
    var now: () -> TimeInterval

    private var trackedChunkIndex: Int?
    private var previousLength: Int?
    private var arrivals: [AidenStreamingTextArrival] = []

    init(now: @escaping () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }) {
        self.now = now
    }

    /// Records the current tail's character length and returns any still-active
    /// arrivals. The first render of a message records its length without
    /// fading; subsequent growth appends a new arrival starting at the previous
    /// length. Switching chunks or shrinking resets the tracker cleanly.
    func record(
        chunkIndex: Int,
        characterCount: Int,
        isStreaming: Bool,
        duration: TimeInterval = AidenMarkdownChunkReveal.deltaFadeDuration
    ) -> [AidenStreamingTextArrival] {
        guard isStreaming else {
            reset()
            return []
        }
        let currentTime = now()
        if trackedChunkIndex != chunkIndex {
            let hadPriorChunk = trackedChunkIndex != nil
            trackedChunkIndex = chunkIndex
            previousLength = characterCount
            if hadPriorChunk, characterCount > 0 {
                arrivals = [AidenStreamingTextArrival(offset: 0, time: currentTime, duration: duration)]
            } else {
                arrivals = []
            }
            return arrivals
        }
        arrivals.removeAll { currentTime - $0.time >= $0.duration || $0.offset >= characterCount }
        if let prev = previousLength {
            if characterCount > prev {
                arrivals.append(AidenStreamingTextArrival(offset: prev, time: currentTime, duration: duration))
            } else if characterCount < prev {
                arrivals.removeAll()
            }
        }
        previousLength = characterCount
        return arrivals
    }

    func activeArrivals(at time: TimeInterval? = nil) -> [AidenStreamingTextArrival] {
        let t = time ?? now()
        return arrivals.filter { t - $0.time < $0.duration }
    }

    func reset() {
        trackedChunkIndex = nil
        previousLength = nil
        arrivals.removeAll()
    }
}

// MARK: - Clean Bare HTTPS URL Display for Markdown

/// Rewrites bare `https://` URLs outside code blocks, inline code spans, and
/// explicit Markdown link labels into `[display](url)` so readers see clean
/// hosts/paths (stripping `https://`, `www.`, and bare root `/`) while `http://`
/// stays explicit and the underlying destination URL is untouched.
enum AidenMarkdownBareURLCleaner {
    static func clean(_ markdown: String, preservesTrailingOpenURL: Bool = false) -> String {
        guard markdown.contains("https://") || markdown.contains("HTTPS://") else { return markdown }
        let lines = markdown.split(separator: "\n", omittingEmptySubsequences: false)
        var result: [String] = []
        result.reserveCapacity(lines.count)
        var openFence: (marker: Character, length: Int)?
        var inCodeSpanRun: Int?

        for (lineIndex, rawLine) in lines.enumerated() {
            let line = String(rawLine)
            let isLastLine = lineIndex == lines.count - 1
            if let fence = openFence {
                result.append(line)
                if closesFence(line, marker: fence.marker, length: fence.length) {
                    openFence = nil
                }
                continue
            }
            if line.allSatisfy({ $0 == " " || $0 == "\t" || $0 == "\r" }) {
                inCodeSpanRun = nil
                result.append(line)
                continue
            }
            if inCodeSpanRun == nil, let opened = opensFence(line) {
                openFence = opened
                result.append(line)
                continue
            }
            if inCodeSpanRun == nil,
               line.hasPrefix("    ") || line.hasPrefix("\t") || looksLikeReferenceDefinition(line) {
                result.append(line)
                continue
            }
            result.append(cleanLine(
                line,
                inCodeSpanRun: &inCodeSpanRun,
                preservesTrailingOpenURL: preservesTrailingOpenURL && isLastLine
            ))
        }
        return result.joined(separator: "\n")
    }

    private static func opensFence(_ line: String) -> (marker: Character, length: Int)? {
        let trimmed = line.drop(while: { $0 == " " })
        let indent = line.count - trimmed.count
        guard indent <= 3, let first = trimmed.first, first == "`" || first == "~" else { return nil }
        let length = trimmed.prefix(while: { $0 == first }).count
        guard length >= 3 else { return nil }
        let rest = trimmed.dropFirst(length)
        if first == "`", rest.contains("`") { return nil }
        return (first, length)
    }

    private static func closesFence(_ line: String, marker: Character, length: Int) -> Bool {
        let trimmed = line.drop(while: { $0 == " " })
        guard line.count - trimmed.count <= 3 else { return false }
        let run = trimmed.prefix(while: { $0 == marker }).count
        guard run >= length else { return false }
        return trimmed.dropFirst(run).allSatisfy { $0 == " " || $0 == "\t" || $0 == "\r" }
    }

    /// CommonMark link reference and footnote definitions (`[id]: https://...`)
    /// must keep their raw destination URL intact.
    private static func looksLikeReferenceDefinition(_ line: String) -> Bool {
        let trimmed = line.drop(while: { $0 == " " })
        guard line.count - trimmed.count <= 3, trimmed.first == "[" else { return false }
        guard let close = trimmed.firstIndex(of: "]") else { return false }
        let afterClose = trimmed.index(after: close)
        return afterClose < trimmed.endIndex && trimmed[afterClose] == ":"
    }

    private static func cleanLine(
        _ line: String,
        inCodeSpanRun: inout Int?,
        preservesTrailingOpenURL: Bool
    ) -> String {
        let chars = Array(line)
        var output = ""
        output.reserveCapacity(line.count)
        var i = 0

        while i < chars.count {
            let ch = chars[i]
            if inCodeSpanRun == nil, ch == "\\", i + 1 < chars.count {
                output.append(ch)
                output.append(chars[i + 1])
                i += 2
                continue
            }
            if ch == "`" {
                let runStart = i
                while i < chars.count, chars[i] == "`" { i += 1 }
                let runLength = i - runStart
                if inCodeSpanRun == nil {
                    inCodeSpanRun = runLength
                } else if inCodeSpanRun == runLength {
                    inCodeSpanRun = nil
                }
                output.append(contentsOf: chars[runStart..<i])
                continue
            }
            if inCodeSpanRun != nil {
                output.append(ch)
                i += 1
                continue
            }

            // Skip Markdown images `![alt](destination)` verbatim without rewriting destination.
            if ch == "!", i + 1 < chars.count, chars[i + 1] == "[",
               let (_, _, destEnd) = parseMarkdownLink(chars, from: i + 1) {
                output.append(contentsOf: chars[i...destEnd])
                i = destEnd + 1
                continue
            }

            // Skip existing Markdown links `[label](destination)` — cleaning only
            // when the label itself equals the bare HTTPS URL.
            if ch == "[", let (labelEnd, destStart, destEnd) = parseMarkdownLink(chars, from: i) {
                let label = String(chars[(i + 1)..<labelEnd])
                let dest = String(chars[destStart..<destEnd])
                if label == dest, let cleaned = AidenLinkPolicy.cleanBareURLDisplay(dest) {
                    output.append("[\(cleaned)](\(dest))")
                } else {
                    output.append(contentsOf: chars[i...destEnd])
                }
                i = destEnd + 1
                continue
            }

            // Angle-bracket autolink `<https://...>`
            if ch == "<", hasHTTPSPrefix(chars, at: i + 1),
               let close = chars[(i + 1)...].firstIndex(of: ">") {
                let rawURL = String(chars[(i + 1)..<close])
                if !rawURL.contains(where: \.isWhitespace),
                   let cleaned = AidenLinkPolicy.cleanBareURLDisplay(rawURL) {
                    output.append("[\(cleaned)](\(rawURL))")
                    i = close + 1
                    continue
                }
            }

            // Bare `https://...` URL
            if hasHTTPSPrefix(chars, at: i), (i == 0 || isBareURLBoundary(chars[i - 1])) {
                let end = scanBareURLEnd(chars, from: i)
                let rawURL = String(chars[i..<end])
                let isOpenAtEnd = preservesTrailingOpenURL && end == chars.count
                if !isOpenAtEnd,
                   let url = URL(string: rawURL),
                   url.host != nil,
                   let cleaned = AidenLinkPolicy.cleanBareURLDisplay(rawURL) {
                    output.append("[\(cleaned)](\(rawURL))")
                } else {
                    output.append(contentsOf: chars[i..<end])
                }
                i = end
                continue
            }

            output.append(ch)
            i += 1
        }
        return output
    }

    private static func hasHTTPSPrefix(_ chars: [Character], at index: Int) -> Bool {
        let target: [Character] = ["h", "t", "t", "p", "s", ":", "/", "/"]
        guard index + target.count <= chars.count else { return false }
        for offset in 0..<target.count {
            if chars[index + offset].lowercased() != String(target[offset]) { return false }
        }
        return true
    }

    private static func isBareURLBoundary(_ prev: Character) -> Bool {
        prev.isWhitespace || "([{\"'*—–:`".contains(prev)
    }

    private static func scanBareURLEnd(_ chars: [Character], from start: Int) -> Int {
        var end = start
        var openParens = 0
        while end < chars.count {
            let ch = chars[end]
            if ch.isWhitespace || ch == "<" || ch == ">" || ch == "\"" || ch == "'" || ch == "\\" || ch == "`" { break }
            if ch == "(" {
                openParens += 1
            } else if ch == ")" {
                if openParens == 0 { break }
                openParens -= 1
            }
            end += 1
        }
        while end > start, ".,;:!?".contains(chars[end - 1]) {
            end -= 1
        }
        return end
    }

    private static func parseMarkdownLink(_ chars: [Character], from start: Int) -> (Int, Int, Int)? {
        guard start < chars.count, chars[start] == "[" else { return nil }
        var bracketCursor = start + 1
        var closeBracket: Int?
        while bracketCursor < chars.count {
            if chars[bracketCursor] == "\\", bracketCursor + 1 < chars.count {
                bracketCursor += 2
                continue
            }
            if chars[bracketCursor] == "]" {
                closeBracket = bracketCursor
                break
            }
            bracketCursor += 1
        }
        guard let closeBracket,
              closeBracket + 1 < chars.count,
              chars[closeBracket + 1] == "("
        else { return nil }
        var depth = 1
        var cursor = closeBracket + 2
        while cursor < chars.count {
            if chars[cursor] == "\\", cursor + 1 < chars.count {
                cursor += 2
                continue
            }
            if chars[cursor] == "(" { depth += 1 }
            else if chars[cursor] == ")" {
                depth -= 1
                if depth == 0 { return (closeBracket, closeBracket + 2, cursor) }
            }
            cursor += 1
        }
        return nil
    }
}

// MARK: - Palette-Aware 4.5:1 Syntax Highlighting

/// WCAG >= 4.5:1 contrast-verified syntax palette derived from the active
/// `AidenPalette` and `ColorScheme` against `AidenMarkdownMetrics.codeBackground`.
struct AidenSyntaxPalette: Equatable, Sendable {
    enum TokenKind: CaseIterable, Equatable, Sendable {
        case keyword
        case string
        case comment
        case number
        case type
        case annotation
    }

    static let minimumContrast = 4.5

    let keywordHex: String
    let stringHex: String
    let commentHex: String
    let numberHex: String
    let typeHex: String
    let annotationHex: String

    private struct CacheKey: Hashable {
        let accentHex: String
        let successHex: String
        let secondaryHex: String
        let warningHex: String
        let activityHex: String
        let dangerHex: String
        let isDark: Bool
    }

    private static let cache = OSAllocatedUnfairLock<[CacheKey: AidenSyntaxPalette]>(initialState: [:])

    static func cached(palette: AidenPalette, colorScheme: ColorScheme) -> AidenSyntaxPalette {
        let key = CacheKey(
            accentHex: palette.accentHex,
            successHex: palette.successHex,
            secondaryHex: palette.secondaryHex,
            warningHex: palette.warningHex,
            activityHex: palette.activityHex,
            dangerHex: palette.dangerHex,
            isDark: colorScheme == .dark
        )
        if let hit = cache.withLock({ $0[key] }) { return hit }
        let created = AidenSyntaxPalette(palette: palette, colorScheme: colorScheme)
        cache.withLock { store in
            if store.count >= 64 { store.removeAll() }
            store[key] = created
        }
        return created
    }

    init(palette: AidenPalette, colorScheme: ColorScheme) {
        let grounds = Self.codeBackgroundGrounds(for: colorScheme)
        let target = colorScheme == .dark ? "#FFFFFF" : "#000000"

        // Derive every token role from the theme's own semantic hues so every
        // preset keeps its distinct mood while guaranteeing >= 4.5:1 contrast.
        let keywordSeed = palette.accentHex
        let stringSeed = palette.successHex
        let commentSeed = palette.secondaryHex
        let numberSeed = palette.warningHex
        let typeSeed = palette.activityHex
        let annotationSeed = Color.mixHex(palette.dangerHex, palette.accentHex, fraction: 0.35)

        keywordHex = Self.contrastSafeHex(keywordSeed, on: grounds, target: target)
        stringHex = Self.contrastSafeHex(stringSeed, on: grounds, target: target)
        commentHex = Self.contrastSafeHex(commentSeed, on: grounds, target: target)
        numberHex = Self.contrastSafeHex(numberSeed, on: grounds, target: target)
        typeHex = Self.contrastSafeHex(typeSeed, on: grounds, target: target)
        annotationHex = Self.contrastSafeHex(annotationSeed, on: grounds, target: target)
    }

    func hex(for kind: TokenKind) -> String {
        switch kind {
        case .keyword: keywordHex
        case .string: stringHex
        case .comment: commentHex
        case .number: numberHex
        case .type: typeHex
        case .annotation: annotationHex
        }
    }

    func color(for kind: TokenKind) -> Color {
        Color(aidenHex: hex(for: kind))
    }

    /// Reference sRGB grounds for `AidenMarkdownMetrics.codeBackground`:
    /// dark uses `#14171F` (`rgb(0.08, 0.09, 0.12)`); light checks both standard
    /// `tertiarySystemGroupedBackground` (`#F2F2F7`) and high-contrast light
    /// (`#E5E5EA` / `#FFFFFF`) so contrast holds under normal and increased contrast.
    static func codeBackgroundGrounds(for colorScheme: ColorScheme) -> [String] {
        colorScheme == .dark ? ["#14171F"] : ["#F2F2F7", "#E5E5EA", "#FFFFFF"]
    }

    static func primaryCodeBackgroundHex(for colorScheme: ColorScheme) -> String {
        colorScheme == .dark ? "#14171F" : "#F2F2F7"
    }

    private static func contrastSafeHex(_ seed: String, on grounds: [String], target: String) -> String {
        let base = Color.mixHex(seed, seed, fraction: 0)
        if grounds.allSatisfy({ Color.contrastRatio(base, $0) >= minimumContrast }) {
            return base
        }
        for step in 1...100 {
            let candidate = Color.mixHex(base, target, fraction: Double(step) / 100)
            if grounds.allSatisfy({ Color.contrastRatio(candidate, $0) >= minimumContrast }) {
                return candidate
            }
        }
        return target
    }
}

/// Fast regex-free tokenizer with incremental prefix reuse for streaming code
/// blocks. Supports Swift, TypeScript, JavaScript, Python, JSON, Bash/Shell,
/// Go, Rust, SQL, HTML/XML, and CSS.
enum AidenSyntaxHighlighter {
    static let maxHighlightedLineUTF8Bytes = 1_000
    static let maxHighlightedUTF8Bytes = 128 * 1024

    static let plainTextLanguages: Set<String> = [
        "text", "txt", "plaintext", "plain", "none", "nohighlight", "no-highlight",
        "raw", "ascii", "output", "log", "md", "markdown", "mdx", "csv", "tsv", "rtf",
    ]

    struct HighlightResult: Sendable {
        var text: AttributedString
        var safePrefixUTF8Count: Int
        var safePrefixText: AttributedString
        var reusedPrefixBytes: Int = 0
    }

    struct ReuseState: Sendable {
        var source: String
        var language: String?
        var palette: AidenSyntaxPalette
        var safePrefixUTF8Count: Int
        var safePrefixText: AttributedString
    }

    static func isPlainText(language: String?) -> Bool {
        guard let name = normalizedLanguage(language) else { return true }
        return plainTextLanguages.contains(name)
    }

    static func highlight(
        _ code: String,
        language: String?,
        palette: AidenPalette,
        colorScheme: ColorScheme,
        maxUTF8Bytes: Int = maxHighlightedUTF8Bytes
    ) -> AttributedString {
        let syntaxPalette = AidenSyntaxPalette.cached(palette: palette, colorScheme: colorScheme)
        return highlightWithSafePrefix(
            code,
            language: language,
            syntaxPalette: syntaxPalette,
            maxUTF8Bytes: maxUTF8Bytes,
            computeSafePrefix: false
        ).text
    }

    static func highlightIncremental(
        _ code: String,
        language: String?,
        syntaxPalette: AidenSyntaxPalette,
        maxUTF8Bytes: Int = maxHighlightedUTF8Bytes,
        reusing previous: ReuseState?
    ) -> HighlightResult {
        guard !isPlainText(language: language) else {
            return HighlightResult(
                text: AttributedString(code),
                safePrefixUTF8Count: 0,
                safePrefixText: AttributedString()
            )
        }
        if let previous,
           previous.language == language,
           previous.palette == syntaxPalette,
           previous.safePrefixUTF8Count > 0,
           code.utf8.count >= previous.safePrefixUTF8Count,
           code.utf8.prefix(previous.safePrefixUTF8Count)
               .elementsEqual(previous.source.utf8.prefix(previous.safePrefixUTF8Count)) {
            let splitUTF8 = code.utf8.index(code.utf8.startIndex, offsetBy: previous.safePrefixUTF8Count)
            let suffix = String(code[splitUTF8...])
            let remainingBudget = max(0, maxUTF8Bytes - previous.safePrefixUTF8Count)
            let suffixResult = highlightWithSafePrefix(
                suffix,
                language: language,
                syntaxPalette: syntaxPalette,
                maxUTF8Bytes: remainingBudget,
                computeSafePrefix: remainingBudget > 0
            )
            var fullText = previous.safePrefixText
            fullText.append(suffixResult.text)
            var newSafeText = previous.safePrefixText
            if suffixResult.safePrefixUTF8Count > 0 {
                newSafeText.append(suffixResult.safePrefixText)
            }
            return HighlightResult(
                text: fullText,
                safePrefixUTF8Count: previous.safePrefixUTF8Count + suffixResult.safePrefixUTF8Count,
                safePrefixText: newSafeText,
                reusedPrefixBytes: previous.safePrefixUTF8Count
            )
        }
        return highlightWithSafePrefix(
            code,
            language: language,
            syntaxPalette: syntaxPalette,
            maxUTF8Bytes: maxUTF8Bytes,
            computeSafePrefix: true
        )
    }

    static func highlightWithSafePrefix(
        _ code: String,
        language: String?,
        syntaxPalette: AidenSyntaxPalette,
        maxUTF8Bytes: Int = maxHighlightedUTF8Bytes,
        computeSafePrefix: Bool = true
    ) -> HighlightResult {
        guard !code.isEmpty, maxUTF8Bytes > 0, let parsed = Language(hint: language) else {
            return HighlightResult(
                text: AttributedString(code),
                safePrefixUTF8Count: 0,
                safePrefixText: AttributedString()
            )
        }
        var mutableCode = code
        mutableCode.makeContiguousUTF8()
        let endLimit = highlightEndIndex(in: mutableCode, maxUTF8Bytes: maxUTF8Bytes)
        var result = AttributedString(mutableCode)
        var lastSafeNewlineEnd: String.Index?

        scanTokens(in: mutableCode, upTo: endLimit, language: parsed) { range, kind in
            if let attrRange = Range(range, in: result) {
                result[attrRange].foregroundColor = syntaxPalette.color(for: kind)
            }
        } onSafeNewline: { newlineEnd in
            lastSafeNewlineEnd = newlineEnd
        }

        if computeSafePrefix,
           let safeEnd = lastSafeNewlineEnd,
           let attrRange = Range(mutableCode.startIndex..<safeEnd, in: result),
           let utf8End = safeEnd.samePosition(in: mutableCode.utf8) {
            let utf8Count = mutableCode.utf8.distance(from: mutableCode.utf8.startIndex, to: utf8End)
            return HighlightResult(
                text: result,
                safePrefixUTF8Count: utf8Count,
                safePrefixText: safeEnd == mutableCode.endIndex ? result : AttributedString(result[attrRange])
            )
        }
        return HighlightResult(text: result, safePrefixUTF8Count: 0, safePrefixText: AttributedString())
    }

    private static func normalizedLanguage(_ hint: String?) -> String? {
        guard let hint,
              let token = hint.split(maxSplits: 1, omittingEmptySubsequences: true, whereSeparator: \.isWhitespace).first
        else { return nil }
        return token.lowercased()
    }

    private static func highlightEndIndex(in code: String, maxUTF8Bytes: Int) -> String.Index {
        guard maxUTF8Bytes > 0, !code.isEmpty else { return code.startIndex }
        let utf8 = code.utf8
        guard utf8.count > maxUTF8Bytes else { return code.endIndex }
        var rawEnd = utf8.index(utf8.startIndex, offsetBy: maxUTF8Bytes)
        while rawEnd > utf8.startIndex, (utf8[rawEnd] & 0xC0) == 0x80 {
            rawEnd = utf8.index(before: rawEnd)
        }
        let lookback = utf8.index(rawEnd, offsetBy: -maxHighlightedLineUTF8Bytes, limitedBy: utf8.startIndex) ?? utf8.startIndex
        if let newline = utf8[lookback..<rawEnd].lastIndex(of: 0x0A) {
            return utf8.index(after: newline)
        }
        return rawEnd
    }

    private static func skipLineIfOverBudget(
        in code: String,
        from start: String.Index,
        limit endLimit: String.Index
    ) -> String.Index? {
        let utf8 = code.utf8
        guard let windowEnd = utf8.index(start, offsetBy: maxHighlightedLineUTF8Bytes + 1, limitedBy: endLimit) else {
            return nil
        }
        if utf8[start..<windowEnd].contains(0x0A) { return nil }
        if let nl = utf8[windowEnd..<endLimit].firstIndex(of: 0x0A) {
            return utf8.index(after: nl)
        }
        return endLimit
    }

    private static func scanTokens(
        in code: String,
        upTo endLimit: String.Index,
        language: Language,
        onToken: (Range<String.Index>, AidenSyntaxPalette.TokenKind) -> Void,
        onSafeNewline: (String.Index) -> Void
    ) {
        var index = code.startIndex
        var atLineStart = true
        while index < endLimit {
            if atLineStart {
                if let afterLongLine = skipLineIfOverBudget(in: code, from: index, limit: endLimit) {
                    // Never advance `onSafeNewline` across a skipped >1KB line:
                    // it may have opened a multi-line comment or literal.
                    index = afterLongLine
                    continue
                }
                atLineStart = false
            }

            let ch = code[index]

            // HTML / XML comments and tags
            if language.isMarkup, ch == "<" {
                if hasPrefix(code, at: index, limit: endLimit, "<!--") {
                    var end = code.index(index, offsetBy: 4, limitedBy: endLimit) ?? endLimit
                    while end < endLimit {
                        if hasPrefix(code, at: end, limit: endLimit, "-->") {
                            end = code.index(end, offsetBy: 3, limitedBy: endLimit) ?? endLimit
                            break
                        }
                        end = code.index(after: end)
                    }
                    onToken(index..<end, .comment)
                    index = end
                    continue
                }
                let nextIdx = code.index(after: index)
                if nextIdx < endLimit {
                    var nameStart = nextIdx
                    if code[nameStart] == "/" || code[nameStart] == "!" {
                        nameStart = code.index(after: nameStart)
                    }
                    if nameStart < endLimit, code[nameStart].isLetter {
                        var nameEnd = nameStart
                        while nameEnd < endLimit,
                              code[nameEnd].isLetter || code[nameEnd].isNumber || "-_:".contains(code[nameEnd]) {
                            nameEnd = code.index(after: nameEnd)
                        }
                        onToken(nameStart..<nameEnd, .keyword)
                        index = nameEnd
                        continue
                    }
                }
            }

            // SQL `--` comments
            if ch == "-", language.dashComments, peek(code, after: index, limit: endLimit) == "-" {
                let end = min(lineEnd(code, from: index), endLimit)
                onToken(index..<end, .comment)
                index = end
                continue
            }

            // Line comments (`//` or `#`)
            if ch == "/", language.slashComments, peek(code, after: index, limit: endLimit) == "/" {
                let end = min(lineEnd(code, from: index), endLimit)
                onToken(index..<end, .comment)
                index = end
                continue
            }
            if ch == "#", language.hashComments {
                let end = min(lineEnd(code, from: index), endLimit)
                onToken(index..<end, .comment)
                index = end
                continue
            }

            // Block comments (`/* ... */`)
            if ch == "/", language.slashComments, peek(code, after: index, limit: endLimit) == "*" {
                var end = code.index(index, offsetBy: 2, limitedBy: endLimit) ?? endLimit
                while end < endLimit {
                    if code[end] == "*", peek(code, after: end, limit: endLimit) == "/" {
                        end = code.index(end, offsetBy: 2, limitedBy: endLimit) ?? endLimit
                        break
                    }
                    end = code.index(after: end)
                }
                onToken(index..<end, .comment)
                index = end
                continue
            }

            // Annotations / attributes / decorators (`@MainActor`, `@property`, `#[derive]`, `@media`)
            if ch == "@", language.atAnnotations {
                var end = code.index(after: index)
                while end < endLimit, code[end].isLetter || code[end].isNumber || code[end] == "_" || code[end] == "-" {
                    end = code.index(after: end)
                }
                if end > code.index(after: index) {
                    onToken(index..<end, .annotation)
                    index = end
                    continue
                }
            }
            if ch == "#", language.rustAttributes, peek(code, after: index, limit: endLimit) == "[" {
                var end = code.index(after: index)
                while end < endLimit, code[end] != "]", !isNewline(code[end]) {
                    end = code.index(after: end)
                }
                if end < endLimit, code[end] == "]" { end = code.index(after: end) }
                onToken(index..<end, .annotation)
                index = end
                continue
            }

            // Python triple-quoted multi-line strings (`"""..."""` or `'''...'''`)
            if language.tripleQuoteStrings, ch == "\"" || ch == "'",
               hasPrefix(code, at: index, limit: endLimit, String(repeating: ch, count: 3)) {
                let delimiter = String(repeating: ch, count: 3)
                var end = code.index(index, offsetBy: 3, limitedBy: endLimit) ?? endLimit
                while end < endLimit {
                    if code[end] == "\\", code.index(after: end) < endLimit {
                        end = code.index(end, offsetBy: 2, limitedBy: endLimit) ?? endLimit
                        continue
                    }
                    if hasPrefix(code, at: end, limit: endLimit, delimiter) {
                        end = code.index(end, offsetBy: 3, limitedBy: endLimit) ?? endLimit
                        break
                    }
                    end = code.index(after: end)
                }
                onToken(index..<end, .string)
                index = end
                continue
            }

            // Multi-line backtick template / raw strings (JS/TS/Go)
            if ch == "`", language.backtickStrings {
                var end = code.index(after: index)
                while end < endLimit, code[end] != "`" {
                    if code[end] == "\\", code.index(after: end) < endLimit {
                        end = code.index(after: end)
                    }
                    end = code.index(after: end)
                }
                if end < endLimit, code[end] == "`" { end = code.index(after: end) }
                onToken(index..<end, .string)
                index = end
                continue
            }

            // Single-line strings (`"..."`, `'...'`)
            if ch == "\"" || (ch == "'" && language.singleQuoteStrings) {
                let quote = ch
                var end = code.index(after: index)
                while end < endLimit, code[end] != quote, !isNewline(code[end]) {
                    if code[end] == "\\", code.index(after: end) < endLimit {
                        end = code.index(after: end)
                    }
                    end = code.index(after: end)
                }
                if end < endLimit, code[end] == quote { end = code.index(after: end) }
                // JSON keys `"key":` highlight as `.type` to distinguish from string values.
                if language.isJSON, quote == "\"" {
                    var look = end
                    while look < endLimit, code[look] == " " || code[look] == "\t" {
                        look = code.index(after: look)
                    }
                    onToken(index..<end, (look < endLimit && code[look] == ":") ? .type : .string)
                } else {
                    onToken(index..<end, .string)
                }
                index = end
                continue
            }

            // Numbers (and CSS hex colors `#RRGGBB`)
            if ch.isNumber {
                var end = code.index(after: index)
                while end < endLimit, code[end].isHexDigit || "xXoObB._".contains(code[end]) {
                    end = code.index(after: end)
                }
                onToken(index..<end, .number)
                index = end
                continue
            }
            if language.isCSS, ch == "#", let next = peek(code, after: index, limit: endLimit), next.isHexDigit {
                var end = code.index(after: index)
                while end < endLimit, code[end].isHexDigit { end = code.index(after: end) }
                onToken(index..<end, .number)
                index = end
                continue
            }

            // Identifiers, keywords, and types
            if ch.isLetter || ch == "_" {
                var end = code.index(after: index)
                while end < endLimit,
                      code[end].isLetter || code[end].isNumber || code[end] == "_" || (language.isCSS && code[end] == "-") {
                    end = code.index(after: end)
                }
                let word = code[index..<end]
                let lookup = language.caseInsensitiveKeywords ? word.lowercased() : String(word)
                if language.keywords.contains(lookup) {
                    onToken(index..<end, .keyword)
                } else if language.isCSS, end < endLimit, code[end] == ":" {
                    onToken(index..<end, .type)
                } else if word.first?.isUppercase == true, !language.isJSON {
                    onToken(index..<end, .type)
                }
                index = end
                continue
            }

            let next = code.index(after: index)
            if isNewline(ch) {
                onSafeNewline(next)
                atLineStart = true
            }
            index = next
        }
    }

    private static func isNewline(_ ch: Character) -> Bool {
        ch == "\n" || ch == "\r\n" || ch == "\r"
    }

    private static func peek(_ code: String, after index: String.Index, limit: String.Index) -> Character? {
        let next = code.index(after: index)
        return next < limit ? code[next] : nil
    }

    private static func hasPrefix(_ code: String, at index: String.Index, limit: String.Index, _ prefix: String) -> Bool {
        guard let end = code.index(index, offsetBy: prefix.count, limitedBy: limit) else { return false }
        return code[index..<end] == prefix
    }

    private static func lineEnd(_ code: String, from index: String.Index) -> String.Index {
        code[index...].firstIndex(where: isNewline) ?? code.endIndex
    }

    private struct Language {
        var keywords: Set<String>
        var slashComments = false
        var hashComments = false
        var dashComments = false
        var singleQuoteStrings = false
        var backtickStrings = false
        var tripleQuoteStrings = false
        var atAnnotations = false
        var rustAttributes = false
        var caseInsensitiveKeywords = false
        var isJSON = false
        var isMarkup = false
        var isCSS = false

        init?(hint: String?) {
            guard let name = AidenSyntaxHighlighter.normalizedLanguage(hint),
                  !AidenSyntaxHighlighter.plainTextLanguages.contains(name)
            else { return nil }
            switch name {
            case "swift":
                keywords = Self.swiftKeywords
                slashComments = true
                atAnnotations = true
            case "js", "jsx", "ts", "tsx", "javascript", "typescript":
                keywords = Self.jsKeywords
                slashComments = true
                singleQuoteStrings = true
                backtickStrings = true
                atAnnotations = true
            case "py", "python":
                keywords = Self.pythonKeywords
                hashComments = true
                singleQuoteStrings = true
                tripleQuoteStrings = true
                atAnnotations = true
            case "json", "jsonc":
                keywords = Self.jsonKeywords
                slashComments = name == "jsonc"
                isJSON = true
            case "sh", "bash", "zsh", "shell", "yaml", "yml", "toml":
                keywords = Self.shellKeywords
                hashComments = true
                singleQuoteStrings = true
            case "go", "golang":
                keywords = Self.goKeywords
                slashComments = true
                backtickStrings = true
            case "rs", "rust":
                keywords = Self.rustKeywords
                slashComments = true
                rustAttributes = true
            case "sql", "sqlite", "postgres", "postgresql", "mysql":
                keywords = Self.sqlKeywords
                dashComments = true
                slashComments = true
                singleQuoteStrings = true
                caseInsensitiveKeywords = true
            case "html", "htm", "xml", "svg":
                keywords = []
                singleQuoteStrings = true
                isMarkup = true
            case "css", "scss", "less":
                keywords = Self.cssKeywords
                slashComments = true
                singleQuoteStrings = true
                atAnnotations = true
                isCSS = true
            default:
                keywords = Self.allKeywords
                slashComments = true
                hashComments = true
                singleQuoteStrings = true
                atAnnotations = true
            }
        }

        static let swiftKeywords: Set<String> = [
            "func", "let", "var", "if", "else", "guard", "return", "for", "while", "switch", "case",
            "break", "continue", "struct", "class", "enum", "protocol", "extension", "import", "init",
            "self", "Self", "static", "private", "public", "internal", "fileprivate", "final", "throws",
            "async", "await", "try", "catch", "do", "defer", "in", "where", "nil", "true", "false",
            "some", "any", "typealias", "inout", "mutating", "nonisolated", "override", "default", "actor",
        ]

        static let jsKeywords: Set<String> = [
            "function", "const", "let", "var", "if", "else", "return", "for", "while", "switch",
            "case", "break", "continue", "class", "extends", "import", "export", "from", "default",
            "new", "this", "static", "async", "await", "try", "catch", "finally", "throw", "typeof",
            "instanceof", "in", "of", "null", "undefined", "true", "false", "interface", "type",
            "enum", "implements", "readonly", "yield", "as", "satisfies",
        ]

        static let pythonKeywords: Set<String> = [
            "def", "class", "if", "elif", "else", "return", "for", "while", "break", "continue",
            "import", "from", "as", "with", "try", "except", "finally", "raise", "lambda", "pass",
            "yield", "global", "nonlocal", "in", "is", "not", "and", "or", "None", "True", "False",
            "async", "await", "self", "match", "case",
        ]

        static let jsonKeywords: Set<String> = ["true", "false", "null"]

        static let shellKeywords: Set<String> = [
            "if", "then", "else", "elif", "fi", "for", "while", "do", "done", "case", "esac",
            "function", "local", "export", "return", "echo", "exit", "set", "source", "in", "true", "false",
        ]

        static let goKeywords: Set<String> = [
            "break", "case", "chan", "const", "continue", "default", "defer", "else", "fallthrough",
            "for", "func", "go", "goto", "if", "import", "interface", "map", "package", "range",
            "return", "select", "struct", "switch", "type", "var", "nil", "true", "false",
        ]

        static let rustKeywords: Set<String> = [
            "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum",
            "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod",
            "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super",
            "trait", "true", "type", "unsafe", "use", "where", "while",
        ]

        static let sqlKeywords: Set<String> = [
            "select", "from", "where", "join", "inner", "left", "right", "outer", "on", "as",
            "insert", "into", "values", "update", "set", "delete", "create", "table", "index",
            "alter", "drop", "group", "by", "order", "having", "limit", "offset", "distinct",
            "and", "or", "not", "null", "is", "in", "like", "between", "case", "when", "then",
            "else", "end", "union", "all", "exists", "primary", "key", "foreign", "references",
            "asc", "desc", "true", "false", "with", "returning",
        ]

        static let cssKeywords: Set<String> = [
            "important", "inherit", "initial", "unset", "none", "auto", "flex", "grid", "block",
            "inline", "relative", "absolute", "fixed", "sticky", "solid", "dashed", "hidden", "visible",
        ]

        static let allKeywords = swiftKeywords
            .union(jsKeywords)
            .union(pythonKeywords)
            .union(goKeywords)
            .union(rustKeywords)
    }
}
