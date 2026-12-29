package sbtbiswas.AidenOnTheGo.features.chat

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.CheckBox
import androidx.compose.material.icons.filled.CheckBoxOutlineBlank
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.config.AidenPalette

private data class AidenMarkdownTheme(
    val textColor: Color,
    val secondaryColor: Color,
    val linkColor: Color,
    val inlineCodeBackground: Color,
    val quoteBar: Color,
    val tableHeaderBackground: Color,
    val tableBorder: Color,
    val isUser: Boolean
)

private fun aidenMarkdownTheme(palette: AidenPalette, isUser: Boolean): AidenMarkdownTheme {
    return if (isUser) {
        val content = palette.accentFill.content
        AidenMarkdownTheme(
            textColor = content,
            secondaryColor = content.copy(alpha = 0.78f),
            linkColor = content,
            inlineCodeBackground = content.copy(alpha = 0.20f),
            quoteBar = content.copy(alpha = 0.45f),
            tableHeaderBackground = content.copy(alpha = 0.14f),
            tableBorder = content.copy(alpha = 0.22f),
            isUser = true
        )
    } else {
        AidenMarkdownTheme(
            textColor = palette.foreground,
            secondaryColor = palette.secondary,
            linkColor = palette.accent,
            inlineCodeBackground = palette.raised,
            quoteBar = palette.accent.copy(alpha = 0.55f),
            tableHeaderBackground = palette.raised,
            tableBorder = palette.secondary.copy(alpha = 0.18f),
            isUser = false
        )
    }
}

/**
 * Renders a parsed GFM reply with native inline text selection, fenced code blocks,
 * inline SVG previews, lists, quotes, and tables. The parse is remembered per [content],
 * so a sealed streaming chunk never parses again.
 */
@Composable
internal fun AidenMarkdownView(
    content: String,
    palette: AidenPalette,
    onOpenUrl: (String) -> Unit,
    modifier: Modifier = Modifier,
    isUser: Boolean = false,
    onCopy: ((String) -> Unit)? = null
) {
    val blocks = remember(content) { AidenMarkdownParser.parse(content) }
    val theme = remember(palette, isUser) { aidenMarkdownTheme(palette, isUser) }
    val context = LocalContext.current
    val fallbackCopy: (String) -> Unit = remember(context) {
        { text ->
            val clipboard = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
            clipboard?.setPrimaryClip(ClipData.newPlainText("Aiden", text))
        }
    }
    val effectiveCopy: (String) -> Unit = onCopy ?: fallbackCopy
    if (blocks.isNotEmpty()) {
        SelectionContainer(modifier = modifier) {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                for (block in blocks) {
                    AidenMarkdownBlockView(
                        block = block,
                        palette = palette,
                        theme = theme,
                        onOpenUrl = onOpenUrl,
                        onCopy = effectiveCopy
                    )
                }
            }
        }
    }
}

@Composable
private fun AidenMarkdownBlockView(
    block: AidenMarkdownBlock,
    palette: AidenPalette,
    theme: AidenMarkdownTheme,
    onOpenUrl: (String) -> Unit,
    onCopy: (String) -> Unit,
    listDepth: Int = 0
) {
    when (block) {
        is AidenMarkdownBlock.Heading -> {
            AidenMarkdownInlineText(
                text = block.text,
                theme = theme,
                onOpenUrl = onOpenUrl,
                style = aidenHeadingStyle(block.level, theme)
            )
        }
        is AidenMarkdownBlock.Paragraph -> {
            AidenMarkdownInlineText(
                text = block.text,
                theme = theme,
                onOpenUrl = onOpenUrl,
                style = aidenBodyStyle(theme)
            )
        }
        is AidenMarkdownBlock.CodeBlock -> {
            AidenCodeBlock(
                code = block.code,
                language = block.language,
                palette = palette,
                onCopy = onCopy,
                isOpen = block.isOpen
            )
        }
        is AidenMarkdownBlock.Quote -> {
            val quoteTheme = theme.copy(textColor = theme.secondaryColor)
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .drawBehind {
                        val barWidth = 3.dp.toPx()
                        drawRoundRect(
                            color = theme.quoteBar,
                            topLeft = Offset(0f, 0f),
                            size = Size(barWidth, size.height),
                            cornerRadius = CornerRadius(barWidth / 2f, barWidth / 2f)
                        )
                    }
                    .padding(start = 14.dp, top = 2.dp, bottom = 2.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp)
            ) {
                for (child in block.blocks) {
                    AidenMarkdownBlockView(
                        block = child,
                        palette = palette,
                        theme = quoteTheme,
                        onOpenUrl = onOpenUrl,
                        onCopy = onCopy,
                        listDepth = listDepth
                    )
                }
            }
        }
        is AidenMarkdownBlock.ListBlock -> {
            AidenMarkdownList(
                block = block,
                palette = palette,
                theme = theme,
                onOpenUrl = onOpenUrl,
                onCopy = onCopy,
                listDepth = listDepth
            )
        }
        is AidenMarkdownBlock.Table -> {
            AidenMarkdownTable(
                block = block,
                palette = palette,
                theme = theme,
                onOpenUrl = onOpenUrl
            )
        }
        AidenMarkdownBlock.HorizontalRule -> {
            HorizontalDivider(
                color = theme.secondaryColor.copy(alpha = 0.25f),
                thickness = 1.dp,
                modifier = Modifier.padding(vertical = 4.dp)
            )
        }
    }
}

@Composable
private fun aidenBodyStyle(theme: AidenMarkdownTheme): TextStyle =
    MaterialTheme.typography.bodyLarge.copy(color = theme.textColor, lineHeight = MESSAGE_LINE_HEIGHT)

@Composable
private fun aidenHeadingStyle(level: Int, theme: AidenMarkdownTheme): TextStyle {
    val typography = MaterialTheme.typography
    return when (level) {
        1 -> typography.headlineSmall.copy(color = theme.textColor, fontWeight = FontWeight.Bold)
        2 -> typography.titleLarge.copy(color = theme.textColor, fontWeight = FontWeight.Bold)
        3 -> typography.titleMedium.copy(
            color = theme.textColor,
            fontWeight = FontWeight.Bold,
            fontSize = 18.sp,
            lineHeight = 24.sp
        )
        4 -> typography.bodyLarge.copy(
            color = theme.textColor,
            fontWeight = FontWeight.SemiBold,
            lineHeight = MESSAGE_LINE_HEIGHT
        )
        5 -> typography.bodyMedium.copy(color = theme.textColor, fontWeight = FontWeight.SemiBold)
        else -> typography.bodySmall.copy(color = theme.secondaryColor, fontWeight = FontWeight.SemiBold)
    }
}

@Composable
private fun AidenMarkdownList(
    block: AidenMarkdownBlock.ListBlock,
    palette: AidenPalette,
    theme: AidenMarkdownTheme,
    onOpenUrl: (String) -> Unit,
    onCopy: (String) -> Unit,
    listDepth: Int
) {
    val bodyStyle = aidenBodyStyle(theme)
    val markerStyle = bodyStyle.copy(
        color = theme.secondaryColor,
        fontWeight = if (block.ordered) FontWeight.Medium else FontWeight.Normal
    )
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        block.items.forEachIndexed { index, item ->
            Row(modifier = Modifier.fillMaxWidth(), verticalAlignment = Alignment.Top) {
                Box(
                    modifier = Modifier.widthIn(min = 22.dp),
                    contentAlignment = Alignment.TopStart
                ) {
                    if (item.checked != null) {
                        Icon(
                            imageVector = if (item.checked) Icons.Default.CheckBox else Icons.Default.CheckBoxOutlineBlank,
                            contentDescription = null,
                            tint = if (item.checked) theme.linkColor else theme.secondaryColor,
                            modifier = Modifier
                                .padding(top = 2.dp)
                                .size(16.dp)
                        )
                    } else {
                        Text(
                            text = if (block.ordered) {
                                "${block.startNumber + index}."
                            } else {
                                aidenListBullet(listDepth)
                            },
                            style = markerStyle,
                            maxLines = 1
                        )
                    }
                }
                Spacer(Modifier.width(6.dp))
                Column(
                    modifier = Modifier.weight(1f),
                    verticalArrangement = Arrangement.spacedBy(4.dp)
                ) {
                    for (child in item.blocks) {
                        AidenMarkdownBlockView(
                            block = child,
                            palette = palette,
                            theme = theme,
                            onOpenUrl = onOpenUrl,
                            onCopy = onCopy,
                            listDepth = listDepth + 1
                        )
                    }
                }
            }
        }
    }
}

private fun aidenListBullet(depth: Int): String = when (depth % 3) {
    0 -> "•"
    1 -> "◦"
    else -> "▪"
}

@Composable
private fun AidenMarkdownTable(
    block: AidenMarkdownBlock.Table,
    palette: AidenPalette,
    theme: AidenMarkdownTheme,
    onOpenUrl: (String) -> Unit
) {
    val imagePlaceholder = stringResource(R.string.markdown_image)
    val headerNodes = remember(block.header) {
        block.header.map { AidenMarkdownParser.parseInline(it) }
    }
    val rowNodes = remember(block.rows) {
        block.rows.map { row -> row.map { AidenMarkdownParser.parseInline(it) } }
    }
    val headerAnnotated = remember(headerNodes, theme, imagePlaceholder) {
        headerNodes.map { buildAidenMarkdownInlineString(it, theme, imagePlaceholder) }
    }
    val rowsAnnotated = remember(rowNodes, theme, imagePlaceholder) {
        rowNodes.map { row ->
            row.map { buildAidenMarkdownInlineString(it, theme, imagePlaceholder) }
        }
    }
    val headerStyle = MaterialTheme.typography.bodyMedium.copy(
        color = theme.textColor,
        fontWeight = FontWeight.SemiBold,
        lineHeight = 20.sp
    )
    val cellStyle = MaterialTheme.typography.bodyMedium.copy(
        color = theme.textColor,
        lineHeight = 20.sp
    )
    val measurer = rememberTextMeasurer()
    val density = LocalDensity.current
    val columnWidths = remember(
        headerAnnotated,
        rowsAnnotated,
        headerStyle,
        cellStyle,
        measurer,
        density
    ) {
        List(block.header.size) { column ->
            var maxWidthPx = 0
            fun measure(text: AnnotatedString, style: TextStyle) {
                val px = measurer.measure(
                    text = text,
                    style = style,
                    softWrap = false,
                    maxLines = 1
                ).size.width
                if (px > maxWidthPx) maxWidthPx = px
            }
            headerAnnotated.getOrNull(column)?.let { measure(it, headerStyle) }
            for (row in rowsAnnotated) {
                row.getOrNull(column)?.let { measure(it, cellStyle) }
            }
            with(density) {
                (maxWidthPx.toDp() + 28.dp).coerceIn(64.dp, 280.dp)
            }
        }
    }
    Box(
        modifier = Modifier
            .fillMaxWidth()
            .horizontalScroll(rememberScrollState())
    ) {
        Column(
            modifier = Modifier
                .clip(RoundedCornerShape(8.dp))
                .border(1.dp, theme.tableBorder, RoundedCornerShape(8.dp))
        ) {
            AidenMarkdownTableRow(
                cells = headerAnnotated,
                alignments = block.alignments,
                widths = columnWidths,
                style = headerStyle,
                onOpenUrl = onOpenUrl,
                background = theme.tableHeaderBackground,
                borderColor = theme.tableBorder
            )
            for (row in rowsAnnotated) {
                HorizontalDivider(color = theme.tableBorder, thickness = 1.dp)
                AidenMarkdownTableRow(
                    cells = row,
                    alignments = block.alignments,
                    widths = columnWidths,
                    style = cellStyle,
                    onOpenUrl = onOpenUrl,
                    background = Color.Transparent,
                    borderColor = theme.tableBorder
                )
            }
        }
    }
}

@Composable
private fun AidenMarkdownTableRow(
    cells: List<AnnotatedString>,
    alignments: List<AidenTableAlignment>,
    widths: List<Dp>,
    style: TextStyle,
    onOpenUrl: (String) -> Unit,
    background: Color,
    borderColor: Color
) {
    Row(modifier = Modifier.height(IntrinsicSize.Min)) {
        cells.forEachIndexed { index, cell ->
            val alignment = alignments.getOrElse(index) { AidenTableAlignment.NONE }
            val textAlign = when (alignment) {
                AidenTableAlignment.CENTER -> TextAlign.Center
                AidenTableAlignment.RIGHT -> TextAlign.End
                AidenTableAlignment.LEFT, AidenTableAlignment.NONE -> TextAlign.Start
            }
            Box(
                modifier = Modifier
                    .width(widths.getOrElse(index) { 64.dp })
                    .fillMaxHeight()
                    .background(background)
                    .drawBehind {
                        if (index < cells.lastIndex) {
                            val stroke = 1.dp.toPx()
                            val x = size.width - stroke / 2f
                            drawLine(
                                color = borderColor,
                                start = Offset(x, 0f),
                                end = Offset(x, size.height),
                                strokeWidth = stroke
                            )
                        }
                    }
                    .padding(horizontal = 10.dp, vertical = 8.dp)
            ) {
                AidenMarkdownAnnotatedText(
                    annotated = cell,
                    onOpenUrl = onOpenUrl,
                    style = style.copy(textAlign = textAlign),
                    modifier = Modifier.fillMaxWidth()
                )
            }
        }
    }
}

@Composable
private fun AidenMarkdownInlineText(
    text: String,
    theme: AidenMarkdownTheme,
    onOpenUrl: (String) -> Unit,
    style: TextStyle,
    modifier: Modifier = Modifier
) {
    val nodes = remember(text) { AidenMarkdownParser.parseInline(text) }
    val imagePlaceholder = stringResource(R.string.markdown_image)
    val annotated = remember(nodes, theme, imagePlaceholder) {
        buildAidenMarkdownInlineString(nodes, theme, imagePlaceholder)
    }
    AidenMarkdownAnnotatedText(annotated, onOpenUrl, style, modifier)
}

@Composable
private fun AidenMarkdownAnnotatedText(
    annotated: AnnotatedString,
    onOpenUrl: (String) -> Unit,
    style: TextStyle,
    modifier: Modifier = Modifier
) {
    Text(
        text = rememberAidenLinkedText(annotated, onOpenUrl),
        style = style,
        modifier = modifier
    )
}

@Composable
private fun rememberAidenLinkedText(
    annotated: AnnotatedString,
    onOpenUrl: (String) -> Unit
): AnnotatedString {
    val currentOnOpenUrl = rememberUpdatedState(onOpenUrl)
    return remember(annotated) {
        val links = annotated.getStringAnnotations(AidenAnnotationTag.LINK.name, 0, annotated.length)
        if (links.isEmpty()) {
            annotated
        } else {
            buildAnnotatedString {
                append(annotated)
                links.forEachIndexed { index, annotation ->
                    addLink(
                        clickable = LinkAnnotation.Clickable(
                            tag = "aiden-md-link-$index-${annotation.start}-${annotation.end}",
                            linkInteractionListener = { currentOnOpenUrl.value(annotation.item) }
                        ),
                        start = annotation.start,
                        end = annotation.end
                    )
                }
            }
        }
    }
}

private fun buildAidenMarkdownInlineString(
    nodes: List<AidenMarkdownInline>,
    theme: AidenMarkdownTheme,
    imagePlaceholder: String
): AnnotatedString {
    val builder = AnnotatedString.Builder()
    appendAidenMarkdownInlines(builder, nodes, theme, imagePlaceholder)
    return builder.toAnnotatedString()
}

private fun appendAidenMarkdownInlines(
    builder: AnnotatedString.Builder,
    nodes: List<AidenMarkdownInline>,
    theme: AidenMarkdownTheme,
    imagePlaceholder: String
) {
    for (node in nodes) {
        when (node) {
            is AidenMarkdownInline.Text -> builder.append(node.text)
            is AidenMarkdownInline.Bold -> {
                val start = builder.length
                appendAidenMarkdownInlines(builder, node.children, theme, imagePlaceholder)
                builder.addStyle(SpanStyle(fontWeight = FontWeight.Bold), start, builder.length)
            }
            is AidenMarkdownInline.Italic -> {
                val start = builder.length
                appendAidenMarkdownInlines(builder, node.children, theme, imagePlaceholder)
                builder.addStyle(SpanStyle(fontStyle = FontStyle.Italic), start, builder.length)
            }
            is AidenMarkdownInline.BoldItalic -> {
                val start = builder.length
                appendAidenMarkdownInlines(builder, node.children, theme, imagePlaceholder)
                builder.addStyle(
                    SpanStyle(fontWeight = FontWeight.Bold, fontStyle = FontStyle.Italic),
                    start,
                    builder.length
                )
            }
            is AidenMarkdownInline.Strikethrough -> {
                val start = builder.length
                appendAidenMarkdownInlines(builder, node.children, theme, imagePlaceholder)
                builder.addStyle(SpanStyle(textDecoration = TextDecoration.LineThrough), start, builder.length)
            }
            is AidenMarkdownInline.Code -> {
                val start = builder.length
                builder.append(node.text)
                builder.addStyle(
                    SpanStyle(
                        fontFamily = FontFamily.Monospace,
                        fontSize = 13.sp,
                        background = theme.inlineCodeBackground
                    ),
                    start,
                    builder.length
                )
            }
            is AidenMarkdownInline.Link -> {
                val start = builder.length
                if (node.children.isEmpty()) {
                    builder.append(node.destination)
                } else {
                    appendAidenMarkdownInlines(builder, node.children, theme, imagePlaceholder)
                }
                val end = builder.length
                builder.addStyle(
                    SpanStyle(color = theme.linkColor, textDecoration = TextDecoration.Underline),
                    start,
                    end
                )
                builder.addStringAnnotation(AidenAnnotationTag.LINK.name, node.destination, start, end)
            }
            is AidenMarkdownInline.Image -> {
                val label = node.alt.ifBlank { imagePlaceholder }
                val start = builder.length
                builder.append(label)
                builder.addStyle(
                    SpanStyle(color = theme.secondaryColor, fontStyle = FontStyle.Italic),
                    start,
                    builder.length
                )
            }
            is AidenMarkdownInline.Mention -> {
                val start = builder.length
                builder.append("@")
                builder.append(node.name)
                builder.addStyle(
                    SpanStyle(color = theme.linkColor, fontWeight = FontWeight.SemiBold),
                    start,
                    builder.length
                )
                builder.addStringAnnotation(
                    AidenAnnotationTag.MENTION.name,
                    node.name,
                    start,
                    builder.length
                )
            }
        }
    }
}
