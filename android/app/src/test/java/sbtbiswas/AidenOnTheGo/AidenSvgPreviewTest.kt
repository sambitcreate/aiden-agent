package sbtbiswas.AidenOnTheGo

import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.features.chat.AidenSvgPreview

class AidenSvgPreviewTest {
    private fun nestedGroupsSvg(groupDepth: Int): String = buildString {
        append("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\">")
        repeat(groupDepth) { append("<g>") }
        repeat(groupDepth) { append("</g>") }
        append("</svg>")
    }

    @Test
    fun deeplyNestedSvgIsRejectedWithoutStackOverflow() {
        for (depth in listOf(500, 1_000, 2_000)) {
            val svg = nestedGroupsSvg(depth)
            assertFalse("depth $depth exceeds MAX_XML_DEPTH", AidenSvgPreview.isWithinXmlDepthLimit(svg))
            assertNull("depth $depth must be rejected cleanly", AidenSvgPreview.document(svg))
        }
    }

    @Test
    fun svgNestingDepthBoundaryAccepts256AndRejects257() {
        val atLimit = nestedGroupsSvg(AidenSvgPreview.MAX_XML_DEPTH - 1)
        assertTrue(AidenSvgPreview.isWithinXmlDepthLimit(atLimit))
        assertNotNull(AidenSvgPreview.document(atLimit))

        val overLimit = nestedGroupsSvg(AidenSvgPreview.MAX_XML_DEPTH)
        assertFalse(AidenSvgPreview.isWithinXmlDepthLimit(overLimit))
        assertNull(AidenSvgPreview.document(overLimit))
    }

    @Test
    fun wideFlatSvgWithSelfClosingElementsAndCommentsStaysWithinDepthLimit() {
        val flatSvg = buildString {
            append("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 100 100\">")
            append("<!-- ")
            repeat(400) { append("<g>") }
            append(" -->")
            repeat(400) { append("<rect x=\"0\" y=\"0\" width=\"1\" height=\"1\" data-label=\"a>b\"/>") }
            append("</svg>")
        }
        assertTrue(AidenSvgPreview.isWithinXmlDepthLimit(flatSvg))
        assertNotNull(AidenSvgPreview.document(flatSvg))
    }

    @Test
    fun depthPrescanRejectsDoctypeAndUnbalancedMarkup() {
        assertFalse(AidenSvgPreview.isWithinXmlDepthLimit("<!DOCTYPE svg><svg/>"))
        assertFalse(AidenSvgPreview.isWithinXmlDepthLimit("<svg></g></svg>"))
        assertFalse(AidenSvgPreview.isWithinXmlDepthLimitFallback("<!DOCTYPE svg><svg/>"))
        assertFalse(AidenSvgPreview.isWithinXmlDepthLimitFallback(nestedGroupsSvg(500)))
        assertTrue(AidenSvgPreview.isWithinXmlDepthLimitFallback(nestedGroupsSvg(10)))
    }
}
