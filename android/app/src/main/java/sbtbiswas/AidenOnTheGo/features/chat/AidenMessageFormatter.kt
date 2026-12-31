package sbtbiswas.AidenOnTheGo.features.chat

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.BaselineShift
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.sp
import sbtbiswas.AidenOnTheGo.config.AidenPalette

enum class AidenAnnotationTag {
    LINK, CODE_INLINE, MENTION
}

/** The inline spans the message renderer styles; the streaming splitter never seals inside one. */
internal val aidenInlineMarkdownPattern by lazy {
    Regex("""(\[[^\]\n]+\]\([^)\n]+\))|(https?://[^\s\t\n]+)|(`[^`\n]+`)|(@\w+)|(\*\*[^*]+\*\*)|(\*[^*]+\*)|(_[^_]+_)|(~~[^~]+~~)|(~[^~]+~)""")
}

/**
 * High-performance regex tokenizer generating AnnotatedString with rich inline styles and clickable link annotations.
 */
fun buildAidenFormattedMessage(
    text: String,
    palette: AidenPalette,
    isUser: Boolean
): AnnotatedString {
    val tokens = aidenInlineMarkdownPattern.findAll(text)
    val inlineCodeBg = if (isUser) palette.accentFill.content.copy(alpha = 0.2f) else palette.canvas
    val linkColor = if (isUser) palette.accentFill.content else palette.accent

    return buildAnnotatedString {
        var cursor = 0
        for (token in tokens) {
            append(text.substring(cursor, token.range.first))
            val raw = token.value

            when {
                raw.startsWith("[") && raw.contains("](") -> {
                    val separator = raw.indexOf("](")
                    val label = raw.substring(1, separator)
                    val reference = raw.substring(separator + 2, raw.length - 1).trim()
                    val opensWorkspaceFile =
                        sbtbiswas.AidenOnTheGo.models.AidenWorkspaceFileLink.path(reference) != null
                    val opensWebLink = reference.startsWith("https://", ignoreCase = true) ||
                        reference.startsWith("http://", ignoreCase = true) ||
                        reference.startsWith("mailto:", ignoreCase = true)
                    if (opensWorkspaceFile || opensWebLink) {
                        val start = length
                        append(label)
                        addStyle(SpanStyle(color = linkColor, textDecoration = TextDecoration.Underline), start, length)
                        addStringAnnotation(AidenAnnotationTag.LINK.name, reference, start, length)
                    } else append(raw)
                }
                raw.startsWith("http://") || raw.startsWith("https://") -> {
                    val start = length
                    append(raw)
                    val end = length
                    addStyle(
                        SpanStyle(
                            color = linkColor,
                            textDecoration = TextDecoration.Underline,
                            fontWeight = FontWeight.Medium
                        ),
                        start, end
                    )
                    addStringAnnotation(AidenAnnotationTag.LINK.name, raw, start, end)
                }
                raw.startsWith("`") && raw.endsWith("`") -> {
                    val content = raw.removeSurrounding("`")
                    val start = length
                    append(content)
                    val end = length
                    addStyle(
                        SpanStyle(
                            fontFamily = FontFamily.Monospace,
                            fontSize = 13.sp,
                            background = inlineCodeBg,
                            baselineShift = BaselineShift(0.1f)
                        ),
                        start, end
                    )
                    addStringAnnotation(AidenAnnotationTag.CODE_INLINE.name, content, start, end)
                }
                raw.startsWith("**") && raw.endsWith("**") -> {
                    val start = length
                    append(raw.removeSurrounding("**"))
                    addStyle(SpanStyle(fontWeight = FontWeight.Bold), start, length)
                }
                raw.startsWith("*") && raw.endsWith("*") -> {
                    val start = length
                    append(raw.removeSurrounding("*"))
                    addStyle(SpanStyle(fontStyle = FontStyle.Italic), start, length)
                }
                raw.startsWith("_") && raw.endsWith("_") -> {
                    val start = length
                    append(raw.removeSurrounding("_"))
                    addStyle(SpanStyle(fontStyle = FontStyle.Italic), start, length)
                }
                raw.startsWith("~~") && raw.endsWith("~~") -> {
                    val start = length
                    append(raw.removeSurrounding("~~"))
                    addStyle(SpanStyle(textDecoration = TextDecoration.LineThrough), start, length)
                }
                raw.startsWith("~") && raw.endsWith("~") -> {
                    val start = length
                    append(raw.removeSurrounding("~"))
                    addStyle(SpanStyle(textDecoration = TextDecoration.LineThrough), start, length)
                }
                raw.startsWith("@") -> {
                    val start = length
                    append(raw)
                    addStyle(SpanStyle(color = linkColor, fontWeight = FontWeight.SemiBold), start, length)
                    addStringAnnotation(AidenAnnotationTag.MENTION.name, raw.drop(1), start, length)
                }
                else -> append(raw)
            }
            cursor = token.range.last + 1
        }
        if (cursor < text.length) {
            append(text.substring(cursor))
        }
    }
}
