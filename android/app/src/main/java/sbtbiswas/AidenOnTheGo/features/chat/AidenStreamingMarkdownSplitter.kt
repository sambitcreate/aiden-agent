package sbtbiswas.AidenOnTheGo.features.chat

/**
 * Seals the settled front of a streaming reply into stable chunks so only the
 * active tail re-renders per tick. A chunk ends only where Markdown cannot
 * carry state across the seam (after a closed code block, a blank line, a
 * heading or a thematic break), and only once it is at least
 * [STABLE_CHUNK_TARGET_UTF8_BYTES] long, so short replies stay one document.
 *
 * Code blocks use the same fenced-code rules as the finished message renderer
 * (leading indentation, fence character, fence length, and info string), so a
 * chunk never splits a block the renderer would show whole, including ``` and
 * ~~~ fences. Prose seams also wait while an inline span the renderer styles
 * (such as `**bold**`, which may run across lines) crosses them, or could once
 * a closing delimiter streams in, so every chunk formats exactly as the
 * finished message would.
 *
 * The chunks plus the tail always reproduce the reply exactly, and a growing
 * reply keeps every chunk it already sealed, with the same id and text.
 */
object AidenStreamingMarkdownSplitter {
    /** Measured in UTF-8 bytes, so the threshold matches the iOS splitter. */
    const val STABLE_CHUNK_TARGET_UTF8_BYTES = 6_000

    /** How a sealed chunk ends. */
    enum class Seam { BLANK_LINE, CODE_FENCE, SINGLE_LINE_BLOCK }

    data class Chunk(
        /** Sequential from 0, stable while the reply only grows. */
        val id: Int,
        /** Offset of the chunk's first character in the reply. */
        val start: Int,
        val text: String,
        val seam: Seam
    )

    data class Segments(val stableChunks: List<Chunk>, val activeMarkdown: String)

    fun split(text: String): Segments = Session().split(text)

    /**
     * Splits one growing reply tick after tick. Each call scans only the text
     * after the last sealed chunk, since a seal always leaves no code block
     * open; a reply that is not a continuation of the previous one starts over.
     */
    class Session {
        private var source = ""
        private var sealedEnd = 0
        private val chunks = ArrayList<Chunk>()

        fun split(text: String): Segments {
            if (sealedEnd > text.length || !text.regionMatches(0, source, 0, sealedEnd)) {
                chunks.clear()
                sealedEnd = 0
            }
            source = text
            sealedEnd = sealFrom(text, sealedEnd, chunks)
            return Segments(chunks.toList(), text.substring(sealedEnd))
        }
    }

    /** Seals chunks from [from], which must not be inside a code block, and returns where the tail starts. */
    private fun sealFrom(text: String, from: Int, stableChunks: MutableList<Chunk>): Int {
        var lineStart = from
        var chunkStart = from
        var chunkBytes = 0
        var openFence: FenceOpening? = null
        // Where the renderer's current prose piece starts, and the inline
        // spans it holds, found once a seam first needs them.
        var proseStart = from
        var spans: List<IntRange>? = null

        while (lineStart < text.length) {
            val lineEnd = lineEnd(text, lineStart)
            val hasLineBreak = lineEnd < text.length
            val nextLineStart = if (hasLineBreak) lineEnd + 1 else text.length
            chunkBytes += utf8Length(text, lineStart, nextLineStart)

            val lineText = text.substring(lineStart, lineEnd)
            var closedFence = false
            val fence = openFence
            if (fence == null) {
                val opening = parseFenceOpening(lineText)
                if (opening != null) openFence = opening
            } else if (isFenceClosing(lineText, fence)) {
                openFence = null
                closedFence = true
                proseStart = nextLineStart
                spans = null
            }

            val seam = when {
                openFence != null -> null
                closedFence -> Seam.CODE_FENCE
                !hasLineBreak -> null
                lineText.isBlank() -> {
                    if (nextNonBlankLineIsIndented(text, nextLineStart)) null else Seam.BLANK_LINE
                }
                isStableSingleLineBlock(lineText.trim()) -> Seam.SINGLE_LINE_BLOCK
                else -> null
            }

            if (seam != null && nextLineStart < text.length && chunkBytes >= STABLE_CHUNK_TARGET_UTF8_BYTES &&
                (spans ?: inlineSpans(text, proseStart).also { spans = it }).none { nextLineStart in (it.first + 1)..it.last }
            ) {
                val chunkText = text.substring(chunkStart, nextLineStart)
                if (chunkText.isNotBlank()) {
                    stableChunks += Chunk(stableChunks.size, chunkStart, chunkText, seam)
                }
                chunkStart = nextLineStart
                chunkBytes = 0
                proseStart = nextLineStart
                spans = null
            }

            lineStart = nextLineStart
        }

        return chunkStart
    }

    /** Closers that complete any inline span still open at the end of the streamed text. */
    private val SPAN_CLOSERS = listOf("", "**", "*", "_", "~")

    private data class FenceLine(val lineStart: Int, val opening: FenceOpening)

    /**
     * The inline spans of the prose piece starting at [start], as offsets in
     * [text]. A piece a closed code block ends is final; an unfinished piece
     * also counts every span a closing delimiter streaming in next would form.
     */
    private fun inlineSpans(text: String, start: Int): List<IntRange> {
        val fenceLine = firstFenceOpeningLine(text, start)
        val proseEnd = fenceLine?.takeIf { hasClosingFence(text, it) }?.lineStart
        val prose = if (proseEnd != null) text.substring(start, proseEnd) else text.substring(start)
        val closers = if (proseEnd != null) SPAN_CLOSERS.take(1) else SPAN_CLOSERS
        return closers.flatMap { closer ->
            aidenInlineMarkdownPattern.findAll(prose + closer).map { (it.range.first + start)..(it.range.last + start) }.toList()
        }
    }

    /** The first line at or after [from] that opens a fenced code block, if any. */
    private fun firstFenceOpeningLine(text: String, from: Int): FenceLine? {
        var lineStart = from
        while (lineStart < text.length) {
            val end = lineEnd(text, lineStart)
            val opening = parseFenceOpening(text.substring(lineStart, end))
            if (opening != null) return FenceLine(lineStart, opening)
            if (end >= text.length) break
            lineStart = end + 1
        }
        return null
    }

    private fun hasClosingFence(text: String, fenceLine: FenceLine): Boolean {
        val openLineEnd = lineEnd(text, fenceLine.lineStart)
        var lineStart = openLineEnd + 1
        while (lineStart < text.length) {
            val end = lineEnd(text, lineStart)
            if (isFenceClosing(text.substring(lineStart, end), fenceLine.opening)) return true
            if (end >= text.length) break
            lineStart = end + 1
        }
        return false
    }

    /** Whether the next non-blank line after [from] starts with indentation (list continuation / indented code). */
    private fun nextNonBlankLineIsIndented(text: String, from: Int): Boolean {
        var lineStart = from
        while (lineStart < text.length) {
            val end = lineEnd(text, lineStart)
            val line = text.substring(lineStart, end)
            if (line.isNotBlank()) {
                val first = line.first()
                return first == ' ' || first == '\t'
            }
            if (end >= text.length) return false
            lineStart = end + 1
        }
        return false
    }

    /** The `\n` ending the line that starts at [start]; a `\r\n` pair does not end a line. */
    private fun lineEnd(text: String, start: Int): Int {
        var searchStart = start
        while (true) {
            val newline = text.indexOf('\n', searchStart)
            if (newline < 0) return text.length
            if (newline == start || text[newline - 1] != '\r') return newline
            searchStart = newline + 1
        }
    }

    private fun utf8Length(text: String, start: Int, end: Int): Int {
        var bytes = 0
        var index = start
        while (index < end) {
            val char = text[index]
            bytes += when {
                char.code < 0x80 -> 1
                char.code < 0x800 -> 2
                // A surrogate pair is one 4-byte scalar; each half counts 2.
                Character.isSurrogate(char) -> 2
                else -> 3
            }
            index++
        }
        return bytes
    }

    private fun isStableSingleLineBlock(trimmed: String): Boolean {
        val headingMarkers = trimmed.takeWhile { it == '#' }.length
        val isHeading = headingMarkers in 1..6 && trimmed.getOrNull(headingMarkers)?.isWhitespace() == true
        return isHeading || trimmed == "---" || trimmed == "***"
    }
}
