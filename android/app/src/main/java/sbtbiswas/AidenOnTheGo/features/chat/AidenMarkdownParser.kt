package sbtbiswas.AidenOnTheGo.features.chat

/**
 * Pure-Kotlin GFM parser for chat replies. No Android or Compose types live here, so
 * the block and inline trees are plain data that can be parsed once and reused.
 */
sealed interface AidenMarkdownBlock {
    data class Heading(val level: Int, val text: String) : AidenMarkdownBlock
    data class Paragraph(val text: String) : AidenMarkdownBlock
    data class CodeBlock(
        val code: String,
        val language: String?,
        val isOpen: Boolean = false
    ) : AidenMarkdownBlock

    data class Quote(val blocks: List<AidenMarkdownBlock>) : AidenMarkdownBlock
    data class ListBlock(
        val ordered: Boolean,
        val startNumber: Int,
        val items: List<AidenListItem>
    ) : AidenMarkdownBlock

    data class Table(
        val header: List<String>,
        val alignments: List<AidenTableAlignment>,
        val rows: List<List<String>>
    ) : AidenMarkdownBlock

    data object HorizontalRule : AidenMarkdownBlock
}

enum class AidenTableAlignment { LEFT, CENTER, RIGHT, NONE }

data class AidenListItem(
    val blocks: List<AidenMarkdownBlock>,
    val checked: Boolean? = null
)

enum class AidenMarkdownFallbackReason { TOO_MANY_CHARACTERS, TOO_MANY_LINES }

/** Parity with the iOS `AidenMarkdownRenderingPolicy` cap for very large replies. */
object AidenMarkdownRenderingPolicy {
    const val MAX_CHARACTER_COUNT = 80_000
    const val MAX_LINE_COUNT = 2_000

    fun fallbackReason(content: String): AidenMarkdownFallbackReason? {
        if (content.codePointCount(0, content.length) > MAX_CHARACTER_COUNT) {
            return AidenMarkdownFallbackReason.TOO_MANY_CHARACTERS
        }
        var lineCount = 1
        var previousWasCarriageReturn = false
        var index = 0
        while (index < content.length) {
            val codePoint = content.codePointAt(index)
            index += Character.charCount(codePoint)
            when (codePoint) {
                0x0A -> {
                    if (!previousWasCarriageReturn) lineCount++
                    previousWasCarriageReturn = false
                }
                0x0D -> {
                    lineCount++
                    previousWasCarriageReturn = true
                }
                0x2028, 0x2029 -> {
                    lineCount++
                    previousWasCarriageReturn = false
                }
                else -> previousWasCarriageReturn = false
            }
            if (lineCount > MAX_LINE_COUNT) return AidenMarkdownFallbackReason.TOO_MANY_LINES
        }
        return null
    }
}

sealed interface AidenMarkdownInline {
    data class Text(val text: String) : AidenMarkdownInline
    data class Bold(val children: List<AidenMarkdownInline>) : AidenMarkdownInline
    data class Italic(val children: List<AidenMarkdownInline>) : AidenMarkdownInline
    data class BoldItalic(val children: List<AidenMarkdownInline>) : AidenMarkdownInline
    data class Strikethrough(val children: List<AidenMarkdownInline>) : AidenMarkdownInline
    data class Code(val text: String) : AidenMarkdownInline
    data class Link(val children: List<AidenMarkdownInline>, val destination: String) : AidenMarkdownInline
    data class Image(val alt: String, val destination: String) : AidenMarkdownInline
    data class Mention(val name: String) : AidenMarkdownInline
}

object AidenMarkdownParser {
    const val MAX_BLOCK_DEPTH = 16
    const val MAX_INLINE_DEPTH = 16

    fun parse(markdown: String): List<AidenMarkdownBlock> {
        val normalized = markdown.replace("\r\n", "\n").replace('\r', '\n')
        if (normalized.isEmpty()) return emptyList()
        return parseBlocks(normalized.split('\n'))
    }

    fun parseInline(text: String): List<AidenMarkdownInline> = InlineParser(text).parse()

    /** The language word of a fence's info string: "swift" from `swift title="a"`. */
    fun languageName(fenceInfo: String?): String? {
        val info = fenceInfo?.trim().orEmpty()
        if (info.isEmpty()) return null
        val word = info.takeWhile { !it.isWhitespace() }
        if (word.isEmpty() || word.startsWith(".")) return null
        if (!word.all { it.isLetterOrDigit() || it in "+#-_." }) return null
        return word
    }

    /** Whether [markdown] begins with a fenced code block that closes later in the text. */
    fun startsWithCodeBlock(markdown: String): Boolean {
        val lines = markdown.split('\n')
        val opening = parseFenceOpening(lines.firstOrNull() ?: return false) ?: return false
        for (index in 1 until lines.size) {
            if (isFenceClosing(lines[index], opening)) return true
        }
        return false
    }

    /** Whether [markdown] ends with the closing fence of a fenced code block. */
    fun endsWithCodeBlock(markdown: String): Boolean {
        val lines = markdown.split('\n')
        var opening: FenceOpening? = null
        for ((index, line) in lines.withIndex()) {
            val current = opening
            if (current == null) {
                val fence = parseFenceOpening(line)
                if (fence != null) opening = fence
            } else if (isFenceClosing(line, current)) {
                opening = null
                if (index == lines.lastIndex) return true
            }
        }
        return false
    }
}

private fun parseBlocks(lines: List<String>, depth: Int = 0): List<AidenMarkdownBlock> {
    if (depth >= AidenMarkdownParser.MAX_BLOCK_DEPTH) {
        val text = lines.joinToString("\n").trim()
        return if (text.isEmpty()) emptyList() else listOf(AidenMarkdownBlock.Paragraph(text))
    }
    val blocks = mutableListOf<AidenMarkdownBlock>()
    var index = 0
    while (index < lines.size) {
        val line = lines[index]
        if (line.isBlank()) {
            index++
            continue
        }

        val fence = parseFenceOpening(line)
        if (fence != null) {
            val parsed = parseFencedCode(lines, index, fence)
            blocks += parsed.first
            index = parsed.second
            continue
        }

        if (isIndentedCodeLine(line)) {
            val parsed = parseIndentedCode(lines, index)
            blocks += parsed.first
            index = parsed.second
            continue
        }

        val heading = parseHeading(line)
        if (heading != null) {
            blocks += heading
            index++
            continue
        }

        if (isHorizontalRule(line)) {
            blocks += AidenMarkdownBlock.HorizontalRule
            index++
            continue
        }

        if (isQuoteLine(line)) {
            val parsed = parseBlockquote(lines, index, depth)
            blocks += parsed.first
            index = parsed.second
            continue
        }

        if (isTableStart(lines, index)) {
            val parsed = parseTable(lines, index)
            blocks += parsed.first
            index = parsed.second
            continue
        }

        val marker = parseListMarker(line)
        if (marker != null) {
            val parsed = parseList(lines, index, marker, depth)
            blocks += parsed.first
            index = parsed.second
            continue
        }

        val paragraph = parseParagraph(lines, index)
        blocks += paragraph.first
        index = paragraph.second
    }
    return blocks
}

internal data class FenceOpening(
    val char: Char,
    val length: Int,
    val indent: Int,
    val info: String
)

internal fun parseFenceOpening(line: String): FenceOpening? {
    var index = 0
    while (index < line.length && line[index] == ' ') index++
    if (index > 3 || index >= line.length) return null
    val char = line[index]
    if (char != '`' && char != '~') return null
    var end = index
    while (end < line.length && line[end] == char) end++
    val length = end - index
    if (length < 3) return null
    val info = line.substring(end).trim()
    if (char == '`' && info.contains('`')) return null
    return FenceOpening(char, length, index, info)
}

internal fun isFenceClosing(line: String, fence: FenceOpening): Boolean {
    var index = 0
    while (index < line.length && line[index] == ' ') index++
    if (index > 3) return false
    var end = index
    while (end < line.length && line[end] == fence.char) end++
    if (end - index < fence.length) return false
    return line.substring(end).isBlank()
}

private fun stripUpToSpaces(line: String, maximum: Int): String {
    var removed = 0
    var index = 0
    while (removed < maximum && index < line.length && line[index] == ' ') {
        removed++
        index++
    }
    return line.substring(index)
}

private fun parseFencedCode(
    lines: List<String>,
    start: Int,
    fence: FenceOpening
): Pair<AidenMarkdownBlock.CodeBlock, Int> {
    val content = mutableListOf<String>()
    var index = start + 1
    var closed = false
    while (index < lines.size) {
        if (isFenceClosing(lines[index], fence)) {
            closed = true
            index++
            break
        }
        content += stripUpToSpaces(lines[index], fence.indent)
        index++
    }
    if (!closed && content.isNotEmpty() && content.last().isEmpty()) {
        // A newline after the last line that arrived is not code.
        content.removeAt(content.lastIndex)
    }
    val language = AidenMarkdownParser.languageName(fence.info)
    return AidenMarkdownBlock.CodeBlock(
        code = content.joinToString("\n"),
        language = language,
        isOpen = !closed
    ) to index
}

private fun isIndentedCodeLine(line: String): Boolean =
    line.startsWith("    ") || line.startsWith("\t")

private fun stripCodeIndent(line: String): String = when {
    line.startsWith("\t") -> line.substring(1)
    line.startsWith("    ") -> line.substring(4)
    else -> line
}

private fun parseIndentedCode(
    lines: List<String>,
    start: Int
): Pair<AidenMarkdownBlock.CodeBlock, Int> {
    val content = mutableListOf<String>()
    var index = start
    while (index < lines.size) {
        val line = lines[index]
        if (line.isBlank()) {
            var next = index + 1
            while (next < lines.size && lines[next].isBlank()) next++
            if (next < lines.size && isIndentedCodeLine(lines[next])) {
                content += ""
                index++
                continue
            }
            break
        }
        if (!isIndentedCodeLine(line)) break
        content += stripCodeIndent(line)
        index++
    }
    while (content.isNotEmpty() && content.last().isEmpty()) {
        content.removeAt(content.lastIndex)
    }
    return AidenMarkdownBlock.CodeBlock(content.joinToString("\n"), null) to index
}

private fun parseHeading(line: String): AidenMarkdownBlock.Heading? {
    var index = 0
    while (index < line.length && line[index] == ' ' && index < 3) index++
    if (index >= line.length || line[index] != '#') return null
    var end = index
    while (end < line.length && line[end] == '#') end++
    val level = end - index
    if (level !in 1..6) return null
    if (end < line.length && line[end] != ' ' && line[end] != '\t') return null
    var content = line.substring(end).trim()
    val closingHashes = Regex("""\s+#+\s*$""").find(content)
    if (closingHashes != null) {
        content = content.substring(0, closingHashes.range.first).trimEnd()
    }
    return AidenMarkdownBlock.Heading(level, content)
}

private fun isHorizontalRule(line: String): Boolean {
    var index = 0
    while (index < line.length && line[index] == ' ' && index < 4) index++
    if (index > 3 || index >= line.length) return false
    val char = line[index]
    if (char != '-' && char != '*' && char != '_') return false
    var count = 0
    while (index < line.length) {
        val current = line[index]
        if (current == char) {
            count++
        } else if (current != ' ' && current != '\t') {
            return false
        }
        index++
    }
    return count >= 3
}

private fun isQuoteLine(line: String): Boolean {
    var index = 0
    while (index < line.length && line[index] == ' ' && index < 4) index++
    return index <= 3 && index < line.length && line[index] == '>'
}

private fun stripQuoteLine(line: String): String {
    var index = 0
    while (index < line.length && line[index] == ' ' && index < 4) index++
    if (index <= 3 && index < line.length && line[index] == '>') {
        index++
        if (index < line.length && line[index] == ' ') index++
        return line.substring(index)
    }
    return line
}

private fun parseBlockquote(
    lines: List<String>,
    start: Int,
    depth: Int
): Pair<AidenMarkdownBlock.Quote, Int> {
    val inner = mutableListOf<String>()
    var index = start
    var lastWasContent = false
    while (index < lines.size) {
        val line = lines[index]
        if (isQuoteLine(line)) {
            val stripped = stripQuoteLine(line)
            inner += stripped
            lastWasContent = stripped.isNotBlank()
            index++
            continue
        }
        if (line.isBlank()) {
            var next = index + 1
            while (next < lines.size && lines[next].isBlank()) next++
            if (next < lines.size && isQuoteLine(lines[next])) {
                inner += ""
                lastWasContent = false
                index = next
                continue
            }
            break
        }
        if (lastWasContent && !startsNonParagraphBlock(lines, index)) {
            inner += line
            index++
            continue
        }
        break
    }
    return AidenMarkdownBlock.Quote(parseBlocks(inner, depth + 1)) to index
}

private fun parseParagraph(
    lines: List<String>,
    start: Int
): Pair<AidenMarkdownBlock.Paragraph, Int> {
    val text = StringBuilder()
    var index = start
    while (index < lines.size) {
        val line = lines[index]
        if (line.isBlank()) break
        if (index > start && startsNonParagraphBlock(lines, index)) break
        if (text.isNotEmpty()) text.append('\n')
        text.append(line.trim())
        index++
    }
    return AidenMarkdownBlock.Paragraph(text.toString()) to index
}

private fun startsNonParagraphBlock(lines: List<String>, index: Int): Boolean {
    val line = lines[index]
    if (line.isBlank()) return true
    if (parseFenceOpening(line) != null) return true
    if (parseHeading(line) != null) return true
    if (isHorizontalRule(line)) return true
    if (isQuoteLine(line)) return true
    val marker = parseListMarker(line)
    // A paragraph is only interrupted by an ordered list that begins at 1 (CommonMark).
    if (marker != null && (!marker.ordered || marker.number == 1)) return true
    if (isTableStart(lines, index)) return true
    return false
}

private fun leadingSpaces(line: String): Int {
    var count = 0
    while (count < line.length && line[count] == ' ') count++
    return count
}

/** Expands leading tabs to the next tab stop of four columns, leaving content untouched. */
private fun expandLeadingTabs(line: String): String {
    var index = 0
    var column = 0
    var sawTab = false
    while (index < line.length) {
        when (line[index]) {
            ' ' -> {
                column++
                index++
            }
            '\t' -> {
                column += 4 - (column % 4)
                sawTab = true
                index++
            }
            else -> break
        }
    }
    if (!sawTab) return line
    return " ".repeat(column) + line.substring(index)
}

private data class ListMarker(
    val ordered: Boolean,
    val number: Int,
    val indent: Int,
    val contentStart: Int,
    val contentIndent: Int,
    val markerChar: Char
)

private fun parseListMarker(input: String): ListMarker? {
    val line = expandLeadingTabs(input)
    var index = 0
    while (index < line.length && line[index] == ' ' && index < 4) index++
    if (index > 3 || index >= line.length) return null
    val indent = index
    val first = line[index]
    val ordered: Boolean
    val markerChar: Char
    val number: Int
    val afterMarker: Int
    if (first == '-' || first == '*' || first == '+') {
        ordered = false
        markerChar = first
        number = 1
        afterMarker = index + 1
    } else if (first.isDigit()) {
        var digitsEnd = index
        while (digitsEnd < line.length && line[digitsEnd].isDigit() && digitsEnd - index < 9) digitsEnd++
        if (digitsEnd == index || digitsEnd >= line.length) return null
        val delimiter = line[digitsEnd]
        if (delimiter != '.' && delimiter != ')') return null
        val parsedNumber = line.substring(index, digitsEnd).toIntOrNull() ?: return null
        ordered = true
        markerChar = delimiter
        number = parsedNumber
        afterMarker = digitsEnd + 1
    } else {
        return null
    }
    if (afterMarker < line.length && line[afterMarker] != ' ' && line[afterMarker] != '\t') return null
    var contentStart = afterMarker
    var spaces = 0
    while (contentStart < line.length && (line[contentStart] == ' ' || line[contentStart] == '\t')) {
        contentStart++
        spaces++
    }
    val contentIndent: Int
    if (contentStart >= line.length) {
        contentStart = line.length
        contentIndent = afterMarker + 1
    } else if (spaces == 0 || spaces > 4) {
        contentStart = afterMarker + 1
        contentIndent = afterMarker + 1
    } else {
        contentIndent = contentStart
    }
    return ListMarker(ordered, number, indent, contentStart, contentIndent, markerChar)
}

private fun sameListKind(marker: ListMarker, reference: ListMarker): Boolean =
    marker.indent == reference.indent &&
        marker.ordered == reference.ordered &&
        marker.markerChar == reference.markerChar

private fun parseTaskCheckbox(content: String): Pair<Boolean, String>? {
    if (content.length < 3 || content[0] != '[' || content[2] != ']') return null
    val checked = when (content[1]) {
        ' ' -> false
        'x', 'X' -> true
        else -> return null
    }
    if (content.length == 3) return checked to ""
    if (!content[3].isWhitespace()) return null
    return checked to content.substring(4).trimStart()
}

private fun parseList(
    lines: List<String>,
    start: Int,
    first: ListMarker,
    depth: Int
): Pair<AidenMarkdownBlock.ListBlock, Int> {
    val items = mutableListOf<AidenListItem>()
    var index = start
    while (index < lines.size) {
        val line = expandLeadingTabs(lines[index])
        val marker = parseListMarker(line) ?: break
        if (!sameListKind(marker, first)) break
        val firstContent = line.substring(marker.contentStart.coerceAtMost(line.length))
        val task = parseTaskCheckbox(firstContent)
        val itemLines = mutableListOf<String>()
        itemLines += task?.second ?: firstContent
        index++
        var lastBlank = false
        while (index < lines.size) {
            val current = expandLeadingTabs(lines[index])
            if (current.isBlank()) {
                var next = index + 1
                while (next < lines.size && lines[next].isBlank()) next++
                if (next >= lines.size) {
                    index = next
                    break
                }
                val nextMarker = parseListMarker(lines[next])
                if (nextMarker != null && nextMarker.indent == first.indent) {
                    index = next
                    break
                }
                if (leadingSpaces(expandLeadingTabs(lines[next])) > first.indent) {
                    itemLines += ""
                    lastBlank = true
                    index = next
                    continue
                }
                index = next
                break
            }
            val currentMarker = parseListMarker(current)
            if (currentMarker != null && currentMarker.indent <= first.indent) break
            val indent = leadingSpaces(current)
            if (indent > first.indent) {
                val strip = minOf(indent, marker.contentIndent)
                itemLines += current.substring(strip.coerceAtMost(current.length))
                lastBlank = false
                index++
            } else if (!lastBlank && !startsNonParagraphBlock(lines, index)) {
                itemLines += current
                lastBlank = false
                index++
            } else {
                break
            }
        }
        items += AidenListItem(parseBlocks(itemLines, depth + 1), task?.first)
        if (index >= lines.size) break
        val nextLine = expandLeadingTabs(lines[index])
        val next = parseListMarker(nextLine) ?: break
        if (!sameListKind(next, first)) break
    }
    val startNumber = if (first.ordered) first.number else 1
    return AidenMarkdownBlock.ListBlock(first.ordered, startNumber, items) to index
}

private fun isTableStart(lines: List<String>, index: Int): Boolean {
    if (index + 1 >= lines.size) return false
    val headerLine = lines[index]
    val delimiterLine = lines[index + 1]
    if (!headerLine.contains('|') || !delimiterLine.contains('|')) return false
    val headerCells = splitTableRow(headerLine)
    val delimiterCells = splitTableRow(delimiterLine)
    if (headerCells.isEmpty() || headerCells.size != delimiterCells.size) return false
    return delimiterCells.all(::isDelimiterCell)
}

private fun isDelimiterCell(cell: String): Boolean {
    var value = cell.trim()
    if (value.isEmpty()) return false
    if (value.startsWith(":")) value = value.substring(1)
    if (value.endsWith(":")) value = value.dropLast(1)
    return value.isNotEmpty() && value.all { it == '-' }
}

private fun parseTableAlignment(cell: String): AidenTableAlignment {
    val value = cell.trim()
    val left = value.startsWith(":")
    val right = value.endsWith(":")
    return when {
        left && right -> AidenTableAlignment.CENTER
        left -> AidenTableAlignment.LEFT
        right -> AidenTableAlignment.RIGHT
        else -> AidenTableAlignment.NONE
    }
}

private fun parseTable(
    lines: List<String>,
    start: Int
): Pair<AidenMarkdownBlock.Table, Int> {
    val header = splitTableRow(lines[start])
    val alignments = splitTableRow(lines[start + 1]).map(::parseTableAlignment)
    val rows = mutableListOf<List<String>>()
    var index = start + 2
    while (index < lines.size) {
        val line = lines[index]
        if (line.isBlank() || !line.contains('|')) break
        if (isQuoteLine(line) || parseFenceOpening(line) != null || parseHeading(line) != null ||
            isHorizontalRule(line) || parseListMarker(line) != null
        ) {
            break
        }
        val cells = splitTableRow(line)
        rows += List(header.size) { column -> cells.getOrElse(column) { "" } }
        index++
    }
    return AidenMarkdownBlock.Table(header, alignments, rows) to index
}

private fun findMatchingBacktickRun(
    line: String,
    from: Int,
    runLength: Int,
    noCloserFrom: MutableMap<Int, Int>
): Int {
    val failedAt = noCloserFrom[runLength]
    if (failedAt != null && from >= failedAt) return -1
    var cursor = from
    while (cursor < line.length) {
        val char = line[cursor]
        if (char == '\\' && cursor + 1 < line.length) {
            cursor += 2
            continue
        }
        if (char == '`') {
            var run = 1
            while (cursor + run < line.length && line[cursor + run] == '`') run++
            if (run == runLength) return cursor
            cursor += run
            continue
        }
        cursor++
    }
    noCloserFrom[runLength] = failedAt?.let { minOf(it, from) } ?: from
    return -1
}

private fun splitTableRow(raw: String): List<String> {
    val line = raw.trim()
    if (line.isEmpty()) return emptyList()
    val cells = mutableListOf<String>()
    val current = StringBuilder()
    var index = 0
    if (line[0] == '|') index = 1
    var inCode = false
    var codeTicks = 0
    var endedOnTrailingPipe = false
    val noCloserFrom = HashMap<Int, Int>()
    while (index < line.length) {
        val char = line[index]
        if (char == '\\' && index + 1 < line.length) {
            val next = line[index + 1]
            if (next == '|') {
                current.append('|')
            } else {
                current.append(char).append(next)
            }
            index += 2
            continue
        }
        if (char == '`') {
            var run = 1
            while (index + run < line.length && line[index + run] == '`') run++
            if (!inCode) {
                if (findMatchingBacktickRun(line, index + run, run, noCloserFrom) >= 0) {
                    inCode = true
                    codeTicks = run
                }
            } else if (run == codeTicks) {
                inCode = false
                codeTicks = 0
            }
            current.append(line, index, index + run)
            index += run
            continue
        }
        if (char == '|' && !inCode) {
            cells += current.toString().trim()
            current.setLength(0)
            if (index == line.lastIndex) {
                endedOnTrailingPipe = true
            }
            index++
            continue
        }
        current.append(char)
        index++
    }
    if (!endedOnTrailingPipe) {
        cells += current.toString().trim()
    }
    return cells
}

private class InlineParser(private val text: String, private val depth: Int = 0) {
    private val output = mutableListOf<AidenMarkdownInline>()
    private val literal = StringBuilder()
    private var index = 0
    private val noCloserFrom = HashMap<String, Int>()
    private val bracketMatches = HashMap<Int, Int>()
    private var bracketMatchesReady = false
    private val parenMatches = HashMap<Int, Int>()
    private var parenNoCloserFrom = -1
    private var parenScanBudget = 0
    private var noAngleCloserFrom = -1
    private var noClosingAngleStart = -1
    private var noClosingAngleEnd = -1

    fun parse(): List<AidenMarkdownInline> {
        if (depth >= AidenMarkdownParser.MAX_INLINE_DEPTH) {
            return if (text.isEmpty()) emptyList() else listOf(AidenMarkdownInline.Text(text))
        }
        while (index < text.length) {
            val char = text[index]
            when {
                char == '\\' -> parseEscape()
                char == '`' -> parseCodeSpan()
                char == '!' && index + 1 < text.length && text[index + 1] == '[' -> {
                    if (!parseLinkOrImage(isImage = true)) {
                        literal.append(char)
                        index++
                    }
                }
                char == '[' -> {
                    if (!parseLinkOrImage(isImage = false)) {
                        literal.append(char)
                        index++
                    }
                }
                char == '<' -> {
                    if (!parseAngleAutolink()) {
                        literal.append(char)
                        index++
                    }
                }
                char == '@' -> {
                    if (!parseMention()) {
                        literal.append(char)
                        index++
                    }
                }
                char == 'h' && startsBareUrl() -> parseBareUrl()
                char == '*' || char == '_' -> {
                    if (char == '_' && index > 0 && text[index - 1].isLetterOrDigit()) {
                        val run = delimiterRun(index, char)
                        literal.append(text, index, index + run)
                        index += run
                    } else if (!parseEmphasis()) {
                        literal.append(char)
                        index++
                    }
                }
                char == '~' -> {
                    val run = delimiterRun(index, '~')
                    if (run > 2) {
                        literal.append(text, index, index + run)
                        index += run
                    } else if (!parseStrikethrough(run)) {
                        literal.append(text, index, index + run)
                        index += run
                    }
                }
                else -> {
                    literal.append(char)
                    index++
                }
            }
        }
        flushLiteral()
        return output.toList()
    }

    private fun flushLiteral() {
        if (literal.isNotEmpty()) {
            output += AidenMarkdownInline.Text(literal.toString())
            literal.setLength(0)
        }
    }

    private fun add(node: AidenMarkdownInline) {
        flushLiteral()
        output += node
    }

    private fun delimiterRun(from: Int, char: Char): Int {
        var end = from
        while (end < text.length && text[end] == char) end++
        return end - from
    }

    private fun parseEscape() {
        if (index + 1 < text.length && isEscapable(text[index + 1])) {
            literal.append(text[index + 1])
            index += 2
        } else {
            literal.append('\\')
            index++
        }
    }

    private fun isEscapable(char: Char): Boolean {
        val code = char.code
        return code in 33..47 || code in 58..64 || code in 91..96 || code in 123..126
    }

    private fun parseCodeSpan() {
        val start = index
        val run = delimiterRun(start, '`')
        val close = findExactDelimiterRun(start + run, '`', run)
        if (close < 0) {
            literal.append(text, start, start + run)
            index = start + run
            return
        }
        var content = text.substring(start + run, close).replace('\n', ' ')
        if (content.length >= 2 && content.first() == ' ' && content.last() == ' ' && content.any { it != ' ' }) {
            content = content.substring(1, content.length - 1)
        }
        add(AidenMarkdownInline.Code(content))
        index = close + run
    }

    private fun findExactDelimiterRun(from: Int, char: Char, length: Int): Int {
        val key = "delimiter:$char:$length"
        val limit = noCloserFrom[key]
        if (limit != null && from >= limit) return -1
        var cursor = from
        while (cursor < text.length) {
            if (text[cursor] == char) {
                val run = delimiterRun(cursor, char)
                if (run == length) return cursor
                cursor += run
            } else {
                cursor++
            }
        }
        noCloserFrom[key] = minOf(noCloserFrom[key] ?: Int.MAX_VALUE, from)
        return -1
    }

    private fun parseLinkOrImage(isImage: Boolean): Boolean {
        if (depth >= AidenMarkdownParser.MAX_INLINE_DEPTH) return false
        val bracket = if (isImage) index + 1 else index
        val closeBracket = findClosingBracket(bracket)
        if (closeBracket < 0) return false
        if (closeBracket + 1 >= text.length || text[closeBracket + 1] != '(') return false
        val closeParen = findClosingParen(closeBracket + 1)
        if (closeParen < 0) return false
        val label = text.substring(bracket + 1, closeBracket)
        val destination = parseLinkDestination(text.substring(closeBracket + 2, closeParen))
        if (destination.isEmpty()) return false
        if (isImage) {
            add(AidenMarkdownInline.Image(label, destination))
        } else {
            add(AidenMarkdownInline.Link(InlineParser(label, depth + 1).parse(), destination))
        }
        index = closeParen + 1
        return true
    }

    private fun ensureBracketMatches() {
        if (bracketMatchesReady) return
        bracketMatchesReady = true
        val stack = ArrayList<Int>()
        var cursor = 0
        while (cursor < text.length) {
            val char = text[cursor]
            if (char == '\\' && cursor + 1 < text.length) {
                cursor += 2
                continue
            }
            if (char == '`') {
                val run = delimiterRun(cursor, '`')
                val close = findExactDelimiterRun(cursor + run, '`', run)
                cursor = if (close >= 0) close + run else cursor + run
                continue
            }
            if (char == '[') {
                stack += cursor
            } else if (char == ']' && stack.isNotEmpty()) {
                val open = stack.removeAt(stack.lastIndex)
                bracketMatches[open] = cursor
            }
            cursor++
        }
    }

    private fun findClosingBracket(open: Int): Int {
        ensureBracketMatches()
        return bracketMatches[open] ?: -1
    }

    private fun findClosingParen(open: Int): Int {
        parenMatches[open]?.let { return it }
        if (parenNoCloserFrom >= 0 && open >= parenNoCloserFrom) return -1
        val maxBudget = (text.length * 4).coerceAtLeast(1_024)
        if (parenScanBudget >= maxBudget) return -1
        var depth = 0
        var quote: Char? = null
        var cursor = open
        var sawClose = false
        var sawNonBlank = false
        val openStack = ArrayDeque<Int>()
        while (cursor < text.length) {
            parenScanBudget++
            if (parenScanBudget > maxBudget) return -1
            val char = text[cursor]
            if (char == '\\' && cursor + 1 < text.length) {
                if (cursor > open) sawNonBlank = true
                cursor += 2
                continue
            }
            if (quote != null) {
                if (char == quote) quote = null
                cursor++
                continue
            }
            if ((char == '"' || char == '\'') && cursor > open && text[cursor - 1].isWhitespace()) {
                quote = char
                sawNonBlank = true
                cursor++
                continue
            }
            if (char == '<' && !sawNonBlank) {
                val angleEnd = findClosingAngle(cursor)
                if (angleEnd > 0) {
                    sawNonBlank = true
                    cursor = angleEnd + 1
                    continue
                }
            }
            if (char == '(') {
                if (cursor > open) sawNonBlank = true
                openStack.addLast(cursor)
                depth++
            } else if (char == ')') {
                sawClose = true
                if (openStack.isNotEmpty()) {
                    val matchedOpen = openStack.removeLast()
                    parenMatches[matchedOpen] = cursor
                }
                depth--
                if (depth == 0) {
                    parenMatches[open] = cursor
                    return cursor
                }
            } else if (cursor > open && !char.isWhitespace()) {
                sawNonBlank = true
            }
            cursor++
        }
        if (!sawClose) {
            parenNoCloserFrom = if (parenNoCloserFrom < 0) open else minOf(parenNoCloserFrom, open)
        }
        return -1
    }

    private fun findClosingAngle(open: Int): Int {
        if (noClosingAngleStart >= 0 && open in noClosingAngleStart until noClosingAngleEnd) return -1
        val maxBudget = (text.length * 4).coerceAtLeast(1_024)
        var cursor = open + 1
        while (cursor < text.length) {
            parenScanBudget++
            if (parenScanBudget > maxBudget) return -1
            val char = text[cursor]
            if (char == '\\' && cursor + 1 < text.length) {
                cursor += 2
                continue
            }
            if (char == '>') return cursor
            if (char == '\n' || char == '\r') {
                noClosingAngleStart = open
                noClosingAngleEnd = cursor
                return -1
            }
            cursor++
        }
        noClosingAngleStart = open
        noClosingAngleEnd = text.length
        return -1
    }

    private fun parseLinkDestination(raw: String): String {
        val trimmed = raw.trim()
        if (trimmed.isEmpty()) return ""
        if (trimmed.startsWith("<")) {
            val close = trimmed.indexOf('>', 1)
            return if (close > 0) unescapeBackslashes(trimmed.substring(1, close).trim()) else ""
        }
        val whitespace = trimmed.indexOfFirst { it.isWhitespace() }
        val destination = if (whitespace < 0) trimmed else trimmed.substring(0, whitespace)
        return unescapeBackslashes(destination.trim())
    }

    private fun unescapeBackslashes(value: String): String {
        if ('\\' !in value) return value
        val result = StringBuilder(value.length)
        var cursor = 0
        while (cursor < value.length) {
            val char = value[cursor]
            if (char == '\\' && cursor + 1 < value.length && isEscapable(value[cursor + 1])) {
                result.append(value[cursor + 1])
                cursor += 2
            } else {
                result.append(char)
                cursor++
            }
        }
        return result.toString()
    }

    private fun parseAngleAutolink(): Boolean {
        if (noAngleCloserFrom >= 0 && index >= noAngleCloserFrom) return false
        var close = -1
        var cursor = index + 1
        while (cursor < text.length) {
            val ch = text[cursor]
            if (ch == '>') {
                close = cursor
                break
            }
            if (ch == '<' || ch.isWhitespace()) {
                return false
            }
            cursor++
        }
        if (close < 0) {
            noAngleCloserFrom = if (noAngleCloserFrom < 0) index else minOf(noAngleCloserFrom, index)
            return false
        }
        val inner = text.substring(index + 1, close)
        if (inner.isEmpty()) return false
        val lower = inner.lowercase()
        if (!lower.startsWith("http://") && !lower.startsWith("https://") && !lower.startsWith("mailto:")) {
            return false
        }
        add(AidenMarkdownInline.Link(listOf(AidenMarkdownInline.Text(inner)), inner))
        index = close + 1
        return true
    }

    private fun parseMention(): Boolean {
        if (index > 0) {
            val previous = text[index - 1]
            if (previous.isLetterOrDigit() || previous == '_') return false
        }
        var end = index + 1
        while (end < text.length && (text[end].isLetterOrDigit() || text[end] == '_')) end++
        if (end == index + 1) return false
        add(AidenMarkdownInline.Mention(text.substring(index + 1, end)))
        index = end
        return true
    }

    private fun startsBareUrl(): Boolean {
        if (index > 0) {
            val previous = text[index - 1]
            if (previous.isLetterOrDigit() || previous == '_') return false
        }
        return text.startsWith("http://", index) || text.startsWith("https://", index)
    }

    private fun parseBareUrl() {
        val start = index
        var end = start
        var openParens = 0
        var closeParens = 0
        var openBrackets = 0
        var closeBrackets = 0
        while (end < text.length) {
            val char = text[end]
            if (char.isWhitespace() || char == '<' || char == '>' || char == '"' || char == '\'') break
            when (char) {
                '(' -> openParens++
                ')' -> closeParens++
                '[' -> openBrackets++
                ']' -> closeBrackets++
            }
            end++
        }
        var trimEnd = end
        while (trimEnd > start) {
            val last = text[trimEnd - 1]
            if (last in ".,;:!?") {
                trimEnd--
                continue
            }
            if (last == ')' && closeParens > openParens) {
                closeParens--
                trimEnd--
                continue
            }
            if (last == ']' && closeBrackets > openBrackets) {
                closeBrackets--
                trimEnd--
                continue
            }
            break
        }
        val url = text.substring(start, trimEnd)
        val schemeEnd = url.indexOf("://")
        if (schemeEnd < 0 || url.length <= schemeEnd + 3) {
            literal.append(text, start, end)
            index = end
            return
        }
        add(AidenMarkdownInline.Link(listOf(AidenMarkdownInline.Text(url)), url))
        index = trimEnd
    }

    private fun parseEmphasis(): Boolean {
        val char = text[index]
        val run = delimiterRun(index, char)
        val widths = when {
            run >= 3 -> intArrayOf(3, 2, 1)
            run == 2 -> intArrayOf(2, 1)
            else -> intArrayOf(1)
        }
        for (width in widths) {
            if (width > run) continue
            val contentStart = index + width
            if (contentStart >= text.length || text[contentStart].isWhitespace()) continue
            val closer = findCloser(char, width, contentStart) ?: continue
            val content = text.substring(contentStart, closer.first)
            if (content.isEmpty()) continue
            val children = InlineParser(content, depth + 1).parse()
            val node = when (width) {
                3 -> AidenMarkdownInline.BoldItalic(children)
                2 -> AidenMarkdownInline.Bold(children)
                else -> AidenMarkdownInline.Italic(children)
            }
            add(node)
            index = closer.second
            return true
        }
        return false
    }

    private fun parseStrikethrough(width: Int): Boolean {
        val contentStart = index + width
        if (contentStart >= text.length || text[contentStart].isWhitespace()) return false
        val closer = findCloser('~', width, contentStart) ?: return false
        val content = text.substring(contentStart, closer.first)
        if (content.isEmpty()) return false
        add(AidenMarkdownInline.Strikethrough(InlineParser(content, depth + 1).parse()))
        index = closer.second
        return true
    }

    private fun findCloser(char: Char, width: Int, from: Int): Pair<Int, Int>? {
        val key = "delimiter:$char:$width"
        val limit = noCloserFrom[key]
        if (limit != null && from >= limit) return null
        var cursor = from
        while (cursor < text.length) {
            val current = text[cursor]
            if (current == '\\' && cursor + 1 < text.length) {
                cursor += 2
                continue
            }
            if (current == '`') {
                val run = delimiterRun(cursor, '`')
                val close = findExactDelimiterRun(cursor + run, '`', run)
                cursor = if (close >= 0) close + run else cursor + run
                continue
            }
            if (current != char) {
                cursor++
                continue
            }
            val run = delimiterRun(cursor, char)
            val runEnd = cursor + run
            val validRun = if (char == '~') {
                run == width
            } else if (width == 1) {
                run == 1 || run >= 3
            } else {
                run >= width
            }
            val precededByWhitespace = cursor > 0 && text[cursor - 1].isWhitespace()
            val followedByAlphanumeric = runEnd < text.length &&
                (text[runEnd].isLetterOrDigit() || text[runEnd] == '_')
            val underscoreOkay = char != '_' || !followedByAlphanumeric
            if (validRun && !precededByWhitespace && underscoreOkay) {
                val closerStart = runEnd - width
                if (closerStart > from && !text[closerStart - 1].isWhitespace()) {
                    return closerStart to runEnd
                }
            }
            cursor = runEnd
        }
        noCloserFrom[key] = minOf(noCloserFrom[key] ?: Int.MAX_VALUE, from)
        return null
    }
}
