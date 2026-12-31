package sbtbiswas.AidenOnTheGo

import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.features.chat.AidenStreamingMarkdownSplitter
import sbtbiswas.AidenOnTheGo.features.chat.AidenStreamingSeams

class AidenStreamingRichTextTest {
    @Test
    fun streamingSeamsReturnEightDpForEverySeamKind() {
        val blankLineChunk = AidenStreamingMarkdownSplitter.Chunk(
            id = 0,
            start = 0,
            text = "First paragraph.\n\n",
            seam = AidenStreamingMarkdownSplitter.Seam.BLANK_LINE
        )
        val headingChunk = AidenStreamingMarkdownSplitter.Chunk(
            id = 1,
            start = 18,
            text = "## Next section\n",
            seam = AidenStreamingMarkdownSplitter.Seam.SINGLE_LINE_BLOCK
        )
        val thematicBreakChunk = AidenStreamingMarkdownSplitter.Chunk(
            id = 2,
            start = 34,
            text = "---\n",
            seam = AidenStreamingMarkdownSplitter.Seam.SINGLE_LINE_BLOCK
        )
        val codeFenceChunk = AidenStreamingMarkdownSplitter.Chunk(
            id = 3,
            start = 38,
            text = "```kotlin\nval answer = 42\n```\n",
            seam = AidenStreamingMarkdownSplitter.Seam.CODE_FENCE
        )

        assertEquals(8.dp, AidenStreamingSeams.BLOCK_GAP)
        assertEquals(8.dp, AidenStreamingSeams.CODE_GAP)
        assertEquals(8.dp, AidenStreamingSeams.gap(blankLineChunk, "Next paragraph."))
        assertEquals(8.dp, AidenStreamingSeams.gap(blankLineChunk, "```kotlin\nval x = 1\n```"))
        assertEquals(8.dp, AidenStreamingSeams.gap(headingChunk, "Body after heading."))
        assertEquals(8.dp, AidenStreamingSeams.gap(thematicBreakChunk, "Body after rule."))
        assertEquals(8.dp, AidenStreamingSeams.gap(codeFenceChunk, "The answer follows the code."))
    }

    @Test
    fun streamingSeamsDetectAdjacentCodeBlocksWithoutFalsePositives() {
        assertTrue(AidenStreamingSeams.joinsCode("```kotlin\nval x = 1\n```", "After"))
        assertTrue(AidenStreamingSeams.joinsCode("Before", "\n```kotlin\nval x = 1\n```"))
        assertFalse(AidenStreamingSeams.joinsCode("First paragraph.\n\n", "Second paragraph."))
        assertFalse(AidenStreamingSeams.joinsCode("## Heading\n", "Paragraph"))
    }
}
