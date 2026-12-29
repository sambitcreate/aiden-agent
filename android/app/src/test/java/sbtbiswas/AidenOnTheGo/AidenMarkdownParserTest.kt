package sbtbiswas.AidenOnTheGo

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.features.chat.AidenListItem
import sbtbiswas.AidenOnTheGo.features.chat.AidenMarkdownBlock
import sbtbiswas.AidenOnTheGo.features.chat.AidenMarkdownInline
import sbtbiswas.AidenOnTheGo.features.chat.AidenMarkdownFallbackReason
import sbtbiswas.AidenOnTheGo.features.chat.AidenMarkdownParser
import sbtbiswas.AidenOnTheGo.features.chat.AidenMarkdownRenderingPolicy
import sbtbiswas.AidenOnTheGo.features.chat.AidenStreamingMarkdownSplitter
import sbtbiswas.AidenOnTheGo.features.chat.AidenStreamingSeams
import sbtbiswas.AidenOnTheGo.features.chat.AidenSvgPreview
import sbtbiswas.AidenOnTheGo.features.chat.AidenTableAlignment
import sbtbiswas.AidenOnTheGo.features.chat.buildAidenFormattedMessage
import sbtbiswas.AidenOnTheGo.models.AidenWorkspaceFileLink
import java.util.Base64

class AidenMarkdownParserTest {
    // MARK: - Blocks

    @Test
    fun headingsParseAtLevelsOneThroughSixAndRejectNonHeadings() {
        assertEquals(
            listOf(AidenMarkdownBlock.Heading(1, "Title")),
            AidenMarkdownParser.parse("# Title")
        )
        assertEquals(
            listOf(AidenMarkdownBlock.Heading(6, "Deep")),
            AidenMarkdownParser.parse("###### Deep ######")
        )
        assertEquals(
            listOf(AidenMarkdownBlock.Paragraph("#hashtag\n####### seven")),
            AidenMarkdownParser.parse("#hashtag\n####### seven")
        )
    }

    @Test
    fun fencedCodeSupportsBackticksTildesLongerFencesAndOpenTail() {
        assertEquals(
            listOf(AidenMarkdownBlock.CodeBlock("val x = 1", "kotlin")),
            AidenMarkdownParser.parse("```kotlin\nval x = 1\n```")
        )
        assertEquals(
            listOf(AidenMarkdownBlock.CodeBlock("ls -la", "sh")),
            AidenMarkdownParser.parse("~~~sh\nls -la\n~~~")
        )
        assertEquals(
            listOf(AidenMarkdownBlock.CodeBlock("```swift\nlet x = 1\n```", "markdown")),
            AidenMarkdownParser.parse("````markdown\n```swift\nlet x = 1\n```\n````")
        )
        assertEquals(
            listOf(AidenMarkdownBlock.CodeBlock("print(1)\nprint(", "py", isOpen = true)),
            AidenMarkdownParser.parse("```py\nprint(1)\nprint(")
        )
        assertEquals(
            listOf(AidenMarkdownBlock.CodeBlock("ls", "sh", isOpen = true)),
            AidenMarkdownParser.parse("~~~sh\nls\n")
        )
    }

    @Test
    fun indentedCodeBlocksAreParsedAfterParagraphs() {
        val blocks = AidenMarkdownParser.parse("Run:\n\n    make build\n    make test")
        assertEquals(
            listOf(
                AidenMarkdownBlock.Paragraph("Run:"),
                AidenMarkdownBlock.CodeBlock("make build\nmake test", null)
            ),
            blocks
        )
    }

    @Test
    fun svgFencesCarryTheirLanguageForPreview() {
        val blocks = AidenMarkdownParser.parse("```svg\n<svg viewBox=\"0 0 10 10\"><rect width=\"10\" height=\"10\"/></svg>\n```")
        val code = blocks.single() as AidenMarkdownBlock.CodeBlock
        assertEquals("svg", code.language)
        assertTrue(code.code.startsWith("<svg"))
        assertFalse(code.isOpen)
    }

    @Test
    fun fenceInfoDropsOptionsAndRejectsNonLanguageInfo() {
        assertEquals("swift", AidenMarkdownParser.languageName("swift title=\"a.swift\""))
        assertEquals("python", AidenMarkdownParser.languageName("  python  "))
        assertNull(AidenMarkdownParser.languageName(""))
        assertNull(AidenMarkdownParser.languageName(null))
        assertNull(AidenMarkdownParser.languageName("{.numberLines}"))
    }

    @Test
    fun tablesParseHeaderAlignmentAndBodyRows() {
        val blocks = AidenMarkdownParser.parse(
            "| Name | Score | Note |\n" +
                "| :--- | :---: | ---: |\n" +
                "| Ada | 10 | **great** |\n" +
                "| Lin | 9 |  |"
        )
        assertEquals(
            listOf(
                AidenMarkdownBlock.Table(
                    header = listOf("Name", "Score", "Note"),
                    alignments = listOf(
                        AidenTableAlignment.LEFT,
                        AidenTableAlignment.CENTER,
                        AidenTableAlignment.RIGHT
                    ),
                    rows = listOf(
                        listOf("Ada", "10", "**great**"),
                        listOf("Lin", "9", "")
                    )
                )
            ),
            blocks
        )
    }

    @Test
    fun tableCellsKeepEscapedPipesAndInlineCodePipes() {
        val table = AidenMarkdownParser.parse(
            "| A | B |\n| --- | --- |\n| a \\| b | `x|y` |"
        ).single() as AidenMarkdownBlock.Table
        assertEquals(listOf("a | b", "`x|y`"), table.rows.single())
    }

    @Test
    fun unorderedOrderedNestedAndTaskListsParse() {
        val unordered = AidenMarkdownParser.parse("- one\n- two\n- three")
        val list = unordered.single() as AidenMarkdownBlock.ListBlock
        assertFalse(list.ordered)
        assertEquals(listOf("one", "two", "three"), list.items.map { itemText(it) })

        val ordered = AidenMarkdownParser.parse("3. three\n4. four").single() as AidenMarkdownBlock.ListBlock
        assertTrue(ordered.ordered)
        assertEquals(3, ordered.startNumber)
        assertEquals(listOf("three", "four"), ordered.items.map { itemText(it) })

        val tasks = AidenMarkdownParser.parse("- [ ] todo\n- [x] done\n- [X] also done")
            .single() as AidenMarkdownBlock.ListBlock
        assertEquals(listOf(false, true, true), tasks.items.map { it.checked })
        assertEquals(listOf("todo", "done", "also done"), tasks.items.map { itemText(it) })
    }

    @Test
    fun nestedListLivesInsideItsParentItem() {
        val list = AidenMarkdownParser.parse("- parent\n  - child\n- sibling").single() as AidenMarkdownBlock.ListBlock
        assertEquals(2, list.items.size)
        val parentBlocks = list.items[0].blocks
        assertEquals(2, parentBlocks.size)
        assertEquals(AidenMarkdownBlock.Paragraph("parent"), parentBlocks[0])
        val nested = parentBlocks[1] as AidenMarkdownBlock.ListBlock
        assertEquals(listOf("child"), nested.items.map { itemText(it) })
        assertEquals(AidenMarkdownBlock.Paragraph("sibling"), list.items[1].blocks.single())
    }

    @Test
    fun blockquotesIncludeNestedQuotes() {
        val quote = AidenMarkdownParser.parse("> outer\n>> inner").single() as AidenMarkdownBlock.Quote
        assertEquals(2, quote.blocks.size)
        assertEquals(AidenMarkdownBlock.Paragraph("outer"), quote.blocks[0])
        val nested = quote.blocks[1] as AidenMarkdownBlock.Quote
        assertEquals(listOf(AidenMarkdownBlock.Paragraph("inner")), nested.blocks)
    }

    @Test
    fun horizontalRulesParseAllMarkerStyles() {
        assertEquals(
            listOf(
                AidenMarkdownBlock.HorizontalRule,
                AidenMarkdownBlock.HorizontalRule,
                AidenMarkdownBlock.HorizontalRule
            ),
            AidenMarkdownParser.parse("---\n\n***\n\n___")
        )
    }

    // MARK: - Inline

    @Test
    fun inlineEmphasisAndStrikethroughParse() {
        assertEquals(
            listOf(AidenMarkdownInline.Bold(listOf(AidenMarkdownInline.Text("bold")))),
            AidenMarkdownParser.parseInline("**bold**")
        )
        assertEquals(
            listOf(AidenMarkdownInline.Italic(listOf(AidenMarkdownInline.Text("italic")))),
            AidenMarkdownParser.parseInline("*italic*")
        )
        assertEquals(
            listOf(AidenMarkdownInline.BoldItalic(listOf(AidenMarkdownInline.Text("both")))),
            AidenMarkdownParser.parseInline("***both***")
        )
        assertEquals(
            listOf(AidenMarkdownInline.Strikethrough(listOf(AidenMarkdownInline.Text("gone")))),
            AidenMarkdownParser.parseInline("~~gone~~")
        )
        assertEquals(
            listOf(AidenMarkdownInline.Bold(listOf(AidenMarkdownInline.Text("under")))),
            AidenMarkdownParser.parseInline("__under__")
        )
        assertEquals(
            listOf(AidenMarkdownInline.Italic(listOf(AidenMarkdownInline.Text("under")))),
            AidenMarkdownParser.parseInline("_under_")
        )
        assertEquals(
            listOf(
                AidenMarkdownInline.Bold(
                    listOf(
                        AidenMarkdownInline.Text("bold and "),
                        AidenMarkdownInline.Italic(listOf(AidenMarkdownInline.Text("nested")))
                    )
                )
            ),
            AidenMarkdownParser.parseInline("**bold and *nested***")
        )
    }

    @Test
    fun inlineCodeSupportsMultipleBackticksAndInnerBackticks() {
        assertEquals(
            listOf(AidenMarkdownInline.Code("code with ` tick")),
            AidenMarkdownParser.parseInline("``code with ` tick``")
        )
        val inline = AidenMarkdownParser.parseInline("use `val x = 1` here")
        assertEquals("use val x = 1 here", inlineText(inline))
    }

    @Test
    fun markdownLinksAndRelativeWorkspaceLinksParseWithoutMangling() {
        val web = AidenMarkdownParser.parseInline("[docs](https://example.com/guide)")
        assertEquals(
            listOf(AidenMarkdownInline.Link(listOf(AidenMarkdownInline.Text("docs")), "https://example.com/guide")),
            web
        )
        assertEquals("docs", inlineText(web))

        val workspace = AidenMarkdownParser.parseInline("Open [source](./src/App.kt) now")
        assertEquals(
            listOf(
                AidenMarkdownInline.Text("Open "),
                AidenMarkdownInline.Link(listOf(AidenMarkdownInline.Text("source")), "./src/App.kt"),
                AidenMarkdownInline.Text(" now")
            ),
            workspace
        )
        assertNotNull(AidenWorkspaceFileLink.path("./src/App.kt"))
    }

    @Test
    fun bareUrlsImagesMentionsAndAutolinksParse() {
        val bare = AidenMarkdownParser.parseInline("see https://example.com/path. next")
        assertEquals(
            listOf(
                AidenMarkdownInline.Text("see "),
                AidenMarkdownInline.Link(
                    listOf(AidenMarkdownInline.Text("https://example.com/path")),
                    "https://example.com/path"
                ),
                AidenMarkdownInline.Text(". next")
            ),
            bare
        )
        assertEquals(
            listOf(AidenMarkdownInline.Image("diagram", "https://example.com/a.png")),
            AidenMarkdownParser.parseInline("![diagram](https://example.com/a.png)")
        )
        assertEquals(
            listOf(
                AidenMarkdownInline.Text("hi "),
                AidenMarkdownInline.Mention("Aiden"),
                AidenMarkdownInline.Text("!")
            ),
            AidenMarkdownParser.parseInline("hi @Aiden!")
        )
        assertEquals(
            listOf(AidenMarkdownInline.Link(listOf(AidenMarkdownInline.Text("https://example.com")), "https://example.com")),
            AidenMarkdownParser.parseInline("<https://example.com>")
        )
    }

    @Test
    fun strikesAndLinksNeverLeaveTheirDelimitersBehind() {
        val nodes = AidenMarkdownParser.parseInline("~~gone~~ and [label](https://example.com/x)")
        val text = inlineText(nodes)
        assertEquals("gone and label", text)
        assertFalse(text.contains("~~"))
        assertFalse(text.contains("]("))
    }

    @Test
    fun escapedMarkdownCharactersStayLiteral() {
        val nodes = AidenMarkdownParser.parseInline("\\*not italic\\* and \\[not a link\\]")
        assertEquals("*not italic* and [not a link]", inlineText(nodes))
        assertTrue(nodes.all { it is AidenMarkdownInline.Text })
    }

    @Test
    fun intrawordUnderscoresStayLiteral() {
        val nodes = AidenMarkdownParser.parseInline("snake_case_name")
        assertEquals(listOf(AidenMarkdownInline.Text("snake_case_name")), nodes)
    }

    // MARK: - Legacy formatter fixes

    @Test
    fun legacyFormatterFixesStrikethroughAndHttpsLinks() {
        val palette = AidenPalette(
            "000000", "000000", "000000", "ffffff", "ffffff", "ffffff", "ffffff", "ffffff", "ffffff"
        )
        val value = buildAidenFormattedMessage(
            "~~gone~~ and [docs](https://example.com/docs) and [src](./src/App.kt)",
            palette,
            false
        )
        assertEquals("gone and docs and src", value.text)
        val links = value.getStringAnnotations("LINK", 0, value.length)
        assertEquals(listOf("https://example.com/docs", "./src/App.kt"), links.map { it.item })
    }

    // MARK: - SVG preview

    @Test
    fun onlyAClosedSmallSvgFenceOffersPreview() {
        assertTrue(AidenSvgPreview.offersView(language = "svg", source = "<svg/>", isOpen = false))
        assertTrue(AidenSvgPreview.offersView(language = "SVG", source = "<svg/>", isOpen = false))
        assertFalse(AidenSvgPreview.offersView(language = "svg", source = "<svg/>", isOpen = true))
        assertFalse(AidenSvgPreview.offersView(language = "xml", source = "<svg/>", isOpen = false))
        assertFalse(AidenSvgPreview.offersView(language = null, source = "<svg/>", isOpen = false))
        assertFalse(AidenSvgPreview.offersView(language = "svg", source = " \n\t ", isOpen = false))

        val cap = AidenSvgPreview.maximumSourceBytes
        val atCap = "<svg>" + "a".repeat(cap - 11) + "</svg>"
        assertEquals(cap, atCap.toByteArray(Charsets.UTF_8).size)
        assertTrue(AidenSvgPreview.offersView(language = "svg", source = atCap, isOpen = false))
        assertFalse(AidenSvgPreview.offersView(language = "svg", source = atCap + "a", isOpen = false))
        val wide = "<svg>" + "é".repeat(cap / 2) + "</svg>"
        assertTrue(wide.length < cap)
        assertFalse(AidenSvgPreview.offersView(language = "svg", source = wide, isOpen = false))
    }

    @Test
    fun svgDocumentDrawsAsAnImageWithCspAndRejectsMalformedSource() {
        val source = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\">" +
            "<rect width=\"10\" height=\"10\"/></svg>"
        val page = AidenSvgPreview.document("\n  $source\n")
        assertNotNull(page)
        assertTrue(page!!.contains("data:image/svg+xml;base64,"))
        assertTrue(page.contains("default-src 'none'"))
        assertTrue(page.contains("script-src 'none'"))
        assertTrue(page.contains("img-src data:"))
        assertFalse(page.contains("<rect"))
        assertEquals(source, drawnSvg(page))

        assertNull(AidenSvgPreview.document("<svg><rect></svg>"))
        assertNull(AidenSvgPreview.document("<html></html>"))
        assertNull(AidenSvgPreview.document(""))
        assertNull(AidenSvgPreview.document("<!DOCTYPE svg><svg/>"))
        val cap = AidenSvgPreview.maximumSourceBytes
        assertNull(AidenSvgPreview.document("<svg>" + "a".repeat(cap) + "</svg>"))
    }

    @Test
    fun svgWithoutNamespaceGetsOneAndBadNamespacesAreRejected() {
        val page = AidenSvgPreview.document("<svg viewBox=\"0 0 10 10\"><rect width=\"10\" height=\"10\"/></svg>")
        assertNotNull(page)
        val drawn = drawnSvg(page!!)
        assertTrue(drawn.startsWith("<svg xmlns=\"http://www.w3.org/2000/svg\""))
        assertTrue(drawn.endsWith("<rect width=\"10\" height=\"10\"/></svg>"))

        assertNull(AidenSvgPreview.document("<x:svg xmlns:x=\"urn:other\"/>"))
        assertNull(AidenSvgPreview.document("<svg xmlns=\"\" viewBox=\"0 0 10 10\"/>"))
        assertNull(AidenSvgPreview.document("<svg viewBox=\"0 0 10 10\" xmlns = ''><rect/></svg>"))
    }


    @Test
    fun nestedListsAllowLeadingTabIndentation() {
        val list = AidenMarkdownParser.parse("- Parent\n\t- Child").single() as AidenMarkdownBlock.ListBlock
        assertEquals(1, list.items.size)
        val parentBlocks = list.items.single().blocks
        assertEquals(2, parentBlocks.size)
        assertEquals(AidenMarkdownBlock.Paragraph("Parent"), parentBlocks[0])
        val nested = parentBlocks[1] as AidenMarkdownBlock.ListBlock
        assertEquals(listOf("Child"), nested.items.map { itemText(it) })
    }

    @Test
    fun orderedListsInterruptParagraphsOnlyWhenStartingAtOne() {
        assertEquals(
            listOf(AidenMarkdownBlock.Paragraph("paragraph\n2. still prose")),
            AidenMarkdownParser.parse("paragraph\n2. still prose")
        )
        val blocks = AidenMarkdownParser.parse("paragraph\n1. item")
        assertEquals(AidenMarkdownBlock.Paragraph("paragraph"), blocks[0])
        val list = blocks[1] as AidenMarkdownBlock.ListBlock
        assertTrue(list.ordered)
        assertEquals(1, list.startNumber)
        assertEquals(listOf("item"), list.items.map { itemText(it) })
    }

    @Test
    fun tablesStopAtListMarkersAndUnmatchedBackticksDoNotSwallowCells() {
        val blocks = AidenMarkdownParser.parse(
            "| A | B |\n| --- | --- |\n| 1 | 2 |\n- item"
        )
        assertEquals(2, blocks.size)
        val table = blocks[0] as AidenMarkdownBlock.Table
        assertEquals(listOf(listOf("1", "2")), table.rows)
        assertTrue(blocks[1] is AidenMarkdownBlock.ListBlock)

        val broken = AidenMarkdownParser.parse(
            "| A | B |\n| --- | --- |\n| `oops | second |"
        ).single() as AidenMarkdownBlock.Table
        assertEquals(listOf("`oops", "second"), broken.rows.single())
    }

    @Test
    fun inlineTildesAndCodeSpansInsideLabelsParse() {
        assertEquals(
            listOf(AidenMarkdownInline.Text("~~~foo~~~")),
            AidenMarkdownParser.parseInline("~~~foo~~~")
        )
        assertEquals(
            listOf(AidenMarkdownInline.Strikethrough(listOf(AidenMarkdownInline.Text("text")))),
            AidenMarkdownParser.parseInline("~text~")
        )
        val link = AidenMarkdownParser.parseInline("[a `]` b](https://example.com/x)").single() as AidenMarkdownInline.Link
        assertEquals("https://example.com/x", link.destination)
        assertEquals("a ] b", inlineText(link.children))
    }

    @Test
    fun linkDestinationsHandleAnglesAndBackslashEscapes() {
        val angle = AidenMarkdownParser.parseInline("[x](<https://example.com/a(b)>)").single() as AidenMarkdownInline.Link
        assertEquals("https://example.com/a(b)", angle.destination)
        val escaped = AidenMarkdownParser.parseInline("[x](https://example.com/a\\)b)").single() as AidenMarkdownInline.Link
        assertEquals("https://example.com/a)b", escaped.destination)
        val backslash = AidenMarkdownParser.parseInline("[x](https://example.com/a\\\\b)").single() as AidenMarkdownInline.Link
        assertEquals("https://example.com/a\\b", backslash.destination)
    }

    @Test
    fun mixedEmphasisClosesItsInnerItalicAndOuterBold() {
        val nodes = AidenMarkdownParser.parseInline("***bold and* italic**")
        assertEquals(
            listOf(
                AidenMarkdownInline.Bold(
                    listOf(
                        AidenMarkdownInline.Italic(listOf(AidenMarkdownInline.Text("bold and"))),
                        AidenMarkdownInline.Text(" italic")
                    )
                )
            ),
            nodes
        )
        assertEquals("bold and italic", inlineText(nodes))
    }

    @Test(timeout = 5_000)
    fun deepAndUnmatchedDelimitersParseWithoutStackOverflowOrQuadraticWork() {
        assertTrue(AidenMarkdownParser.parse("> ".repeat(5_000)).isNotEmpty())
        assertTrue(AidenMarkdownParser.parse("- ".repeat(5_000)).isNotEmpty())
        assertTrue(AidenMarkdownParser.parseInline("*(".repeat(3_000)).isNotEmpty())
        val unmatched = "*a ".repeat(10_000)
        assertEquals(unmatched, inlineText(AidenMarkdownParser.parseInline(unmatched)))
    }

    @Test
    fun renderingPolicyCapsCharactersAndCrossPlatformLineBreaks() {
        assertNull(AidenMarkdownRenderingPolicy.fallbackReason("a".repeat(AidenMarkdownRenderingPolicy.MAX_CHARACTER_COUNT)))
        assertEquals(
            AidenMarkdownFallbackReason.TOO_MANY_CHARACTERS,
            AidenMarkdownRenderingPolicy.fallbackReason(
                "a".repeat(AidenMarkdownRenderingPolicy.MAX_CHARACTER_COUNT + 1)
            )
        )
        val allowedLines = List(AidenMarkdownRenderingPolicy.MAX_LINE_COUNT) { "line" }.joinToString("\r\n")
        assertNull(AidenMarkdownRenderingPolicy.fallbackReason(allowedLines))
        assertEquals(
            AidenMarkdownFallbackReason.TOO_MANY_LINES,
            AidenMarkdownRenderingPolicy.fallbackReason(allowedLines + "\u2028overflow")
        )
    }


    @Test
    fun streamingSplitterTracksTildeAndLongerFences() {
        val prose = "Line of prose.\n".repeat(450)
        val tilde = AidenStreamingMarkdownSplitter.split("$prose~~~\ncode\n\nmore code\n~~~\nStill")
        assertEquals(1, tilde.stableChunks.size)
        assertEquals(AidenStreamingMarkdownSplitter.Seam.CODE_FENCE, tilde.stableChunks.single().seam)
        assertEquals("Still", tilde.activeMarkdown)

        val long = AidenStreamingMarkdownSplitter.split(
            "$prose````markdown\n```swift\nlet a = 1\n\nlet b = 2\n```\n````\nStill"
        )
        assertEquals(1, long.stableChunks.size)
        assertEquals(AidenStreamingMarkdownSplitter.Seam.CODE_FENCE, long.stableChunks.single().seam)
        assertEquals("Still", long.activeMarkdown)
    }

    @Test
    fun streamingSplitterRefusesBlankLineSeamBeforeIndentedLine() {
        val body = "A".repeat(6_100)
        val indented = AidenStreamingMarkdownSplitter.split("$body\n\n  continuation")
        assertTrue(indented.stableChunks.isEmpty())

        val plain = AidenStreamingMarkdownSplitter.split("$body\n\nnext")
        assertEquals(1, plain.stableChunks.size)
        assertEquals(AidenStreamingMarkdownSplitter.Seam.BLANK_LINE, plain.stableChunks.single().seam)
    }

    @Test
    fun streamingSeamsUseParserFenceInspectionForInfoStrings() {
        assertTrue(AidenStreamingSeams.joinsCode("", "```c++\nint x = 1;\n```"))
        assertTrue(AidenStreamingSeams.joinsCode("```c#\nclass A {}\n```", "next"))
        assertTrue(AidenStreamingSeams.joinsCode("", "```swift title=\"a b\"\nlet x = 1\n```"))
        assertFalse(AidenStreamingSeams.joinsCode("```c++\nint x = 1;", "next"))
    }

    @Test(timeout = 5_000)
    fun linearPerformanceOnPathologicalUrlAngleParenAndTableBacktickInputs() {
        val bareUrl = "https://" + ")".repeat(79_990)
        assertTrue(AidenMarkdownParser.parseInline(bareUrl).isNotEmpty())

        val angleRun = "<".repeat(80_000)
        assertTrue(AidenMarkdownParser.parseInline(angleRun).isNotEmpty())

        val parenRun = "[a](".repeat(19_999) + ")"
        assertTrue(AidenMarkdownParser.parseInline(parenRun).isNotEmpty())

        val angleParenRun = "[a](<)".repeat(13_333)
        assertTrue(AidenMarkdownParser.parseInline(angleParenRun).isNotEmpty())

        val tableBackticks = "| a |\n| - |\n" + "| `".repeat(26_000)
        assertTrue(AidenMarkdownParser.parse(tableBackticks).isNotEmpty())
    }

    private fun drawnSvg(page: String): String {
        val marker = "data:image/svg+xml;base64,"
        val start = page.indexOf(marker) + marker.length
        val end = page.indexOf('"', start)
        return String(Base64.getDecoder().decode(page.substring(start, end)), Charsets.UTF_8)
    }

    private fun itemText(item: AidenListItem): String = item.blocks
        .filterIsInstance<AidenMarkdownBlock.Paragraph>()
        .joinToString("\n") { it.text }

    private fun inlineText(nodes: List<AidenMarkdownInline>): String = nodes.joinToString("") { node ->
        when (node) {
            is AidenMarkdownInline.Text -> node.text
            is AidenMarkdownInline.Bold -> inlineText(node.children)
            is AidenMarkdownInline.Italic -> inlineText(node.children)
            is AidenMarkdownInline.BoldItalic -> inlineText(node.children)
            is AidenMarkdownInline.Strikethrough -> inlineText(node.children)
            is AidenMarkdownInline.Code -> node.text
            is AidenMarkdownInline.Link -> inlineText(node.children)
            is AidenMarkdownInline.Image -> node.alt
            is AidenMarkdownInline.Mention -> "@${node.name}"
        }
    }
}
