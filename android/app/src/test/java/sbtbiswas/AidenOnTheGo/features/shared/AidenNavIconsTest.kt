package sbtbiswas.AidenOnTheGo.features.shared

import java.io.File
import javax.xml.parsers.DocumentBuilderFactory
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.w3c.dom.Element

class AidenNavIconsTest {
    private val drawableDir = File("src/main/res/drawable")
    private val canonicalDir = File("../../assets/mobile-nav-icons")
    private val androidNs = "http://schemas.android.com/apk/res/android"

    private data class CanonicalPath(
        val d: String,
        val hasFill: Boolean,
        val evenOdd: Boolean,
        val hasStroke: Boolean,
        val strokeWidth: String,
        val strokeLineCap: String,
        val strokeLineJoin: String
    )

    private fun parseCanonicalSvg(file: File): List<CanonicalPath> {
        val doc = DocumentBuilderFactory.newInstance().apply { isNamespaceAware = true }
            .newDocumentBuilder()
            .parse(file)
        assertEquals("0 0 24 24", doc.documentElement.getAttribute("viewBox"))
        val nodes = doc.getElementsByTagName("path")
        return (0 until nodes.length).map { index ->
            val el = nodes.item(index) as Element
            CanonicalPath(
                d = el.getAttribute("d").trim(),
                hasFill = el.getAttribute("fill").let { it.isNotEmpty() && it != "none" },
                evenOdd = el.getAttribute("fill-rule") == "evenodd",
                hasStroke = el.getAttribute("stroke").let { it.isNotEmpty() && it != "none" },
                strokeWidth = el.getAttribute("stroke-width"),
                strokeLineCap = el.getAttribute("stroke-linecap"),
                strokeLineJoin = el.getAttribute("stroke-linejoin")
            )
        }
    }

    private fun parseVectorDrawable(file: File): List<CanonicalPath> {
        val doc = DocumentBuilderFactory.newInstance().apply { isNamespaceAware = true }
            .newDocumentBuilder()
            .parse(file)
        val vector = doc.documentElement
        assertEquals("vector", vector.tagName)
        assertEquals("24", vector.getAttributeNS(androidNs, "viewportWidth"))
        assertEquals("24", vector.getAttributeNS(androidNs, "viewportHeight"))
        val nodes = doc.getElementsByTagName("path")
        return (0 until nodes.length).map { index ->
            val el = nodes.item(index) as Element
            val fillColor = el.getAttributeNS(androidNs, "fillColor")
            val strokeColor = el.getAttributeNS(androidNs, "strokeColor")
            if (fillColor.isNotEmpty()) {
                assertEquals("${file.name} fillColor must be monochrome black for tinting", "#FF000000", fillColor)
            }
            if (strokeColor.isNotEmpty()) {
                assertEquals("${file.name} strokeColor must be monochrome black for tinting", "#FF000000", strokeColor)
            }
            CanonicalPath(
                d = el.getAttributeNS(androidNs, "pathData").trim(),
                hasFill = fillColor.isNotEmpty(),
                evenOdd = el.getAttributeNS(androidNs, "fillType") == "evenOdd",
                hasStroke = strokeColor.isNotEmpty(),
                strokeWidth = el.getAttributeNS(androidNs, "strokeWidth"),
                strokeLineCap = el.getAttributeNS(androidNs, "strokeLineCap"),
                strokeLineJoin = el.getAttributeNS(androidNs, "strokeLineJoin")
            )
        }
    }

    @Test
    fun allNavIconVariantsMapToDistinctNonZeroDrawables() {
        val allIds = AidenNavIcon.entries.flatMap { icon ->
            listOf(icon.filledRes, icon.outlinedRes)
        }
        assertTrue("all drawable ids must be non-zero", allIds.all { it != 0 })
        assertEquals("every nav icon variant must map to its own drawable", allIds.size, allIds.toSet().size)
    }

    @Test
    fun generatedVectorDrawablesMatchCanonicalSvgsInGeometryAndPaint() {
        val expectedFiles = mutableSetOf<String>()
        AidenNavIcon.entries.forEach { icon ->
            listOf(true, false).forEach { filled ->
                val slug = icon.name.lowercase()
                val variant = if (filled) "filled" else "outlined"
                val canonicalSvg = File(canonicalDir, "$slug-$variant.svg")
                assertTrue("missing canonical SVG: ${canonicalSvg.path}", canonicalSvg.isFile)

                val xmlName = "ic_nav_${slug}_$variant.xml"
                expectedFiles += xmlName
                val xmlFile = File(drawableDir, xmlName)
                assertTrue("missing VectorDrawable: ${xmlFile.path}", xmlFile.isFile)

                val canonicalPaths = parseCanonicalSvg(canonicalSvg)
                val drawablePaths = parseVectorDrawable(xmlFile)
                assertTrue("${xmlFile.name} must contain at least one path", drawablePaths.isNotEmpty())
                assertEquals("${xmlFile.name} drifted from ${canonicalSvg.name}", canonicalPaths, drawablePaths)
            }
        }
        val actualNavDrawables = drawableDir.listFiles { file ->
            file.name.startsWith("ic_nav_") && file.extension == "xml"
        }?.map { it.name }?.toSet().orEmpty()
        assertEquals("unexpected or missing ic_nav_*.xml drawables", expectedFiles, actualNavDrawables)
    }
}
