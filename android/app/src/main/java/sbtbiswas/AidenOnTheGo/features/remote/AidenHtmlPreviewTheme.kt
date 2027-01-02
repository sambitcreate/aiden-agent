package sbtbiswas.AidenOnTheGo.features.remote

import androidx.compose.ui.graphics.Color
import java.util.Locale
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.models.AidenVisualDocumentScheme

/** The three UI font families a sandboxed preview page can inherit from Aiden. */
enum class AidenHtmlPreviewUiFont(val cssFamily: String) {
    SYSTEM("-apple-system,system-ui,sans-serif"),
    ROUNDED("ui-rounded,-apple-system,system-ui,sans-serif"),
    HUMANIST("\"Avenir Next\",-apple-system,sans-serif")
}

/** The three monospace font families a sandboxed preview page can inherit from Aiden. */
enum class AidenHtmlPreviewCodeFont(val cssFamily: String) {
    SF_MONO("ui-monospace,\"SF Mono\",Menlo,monospace"),
    MENLO("Menlo,ui-monospace,monospace"),
    MONACO("Monaco,ui-monospace,monospace")
}

/**
 * The style sheet a sandboxed HTML preview starts from, so an unstyled page looks
 * like Aiden. Every rule sits under `:where()`, which has zero specificity: any
 * rule of the page's own, even a bare `body{…}`, wins. The variable names match
 * the desktop's `GENERATIVE_UI_THEME_VARIABLES`, so one instruction to an agent
 * styles a page on both iOS and Android.
 */
object AidenHtmlPreviewTheme {
    fun css(
        palette: AidenPalette,
        scheme: AidenVisualDocumentScheme,
        uiFont: AidenHtmlPreviewUiFont = AidenHtmlPreviewUiFont.SYSTEM,
        codeFont: AidenHtmlPreviewCodeFont = AidenHtmlPreviewCodeFont.SF_MONO,
        bodySize: Float = 16f
    ): String {
        val size = "${bodySize}px"
        val variables = listOf(
            "--surface-background" to palette.canvasHex,
            "--surface-popover" to palette.raisedHex,
            "--text-primary" to palette.foregroundHex,
            "--text-secondary" to palette.secondaryHex,
            "--border-separator" to rgb(palette.foregroundHex, "0.087"),
            "--accent" to palette.accentHex,
            "--fill-accent" to hex(palette.accentFill.fill),
            "--fill-accent-foreground" to hex(palette.accentFill.content),
            "--font-ui-family" to uiFont.cssFamily,
            "--font-code-family" to codeFont.cssFamily,
            "--ui-font-size" to size
        ).joinToString(";") { (name, value) -> "$name:$value" }
        val colorScheme = if (scheme == AidenVisualDocumentScheme.DARK) "dark" else "light"
        return ":where(:root){$variables;color-scheme:$colorScheme;background:var(--surface-background);" +
            "color:var(--text-primary);font-family:var(--font-ui-family);font-size:$size;" +
            "-webkit-text-size-adjust:100%}" +
            ":where(body){margin:0;padding:16px}" +
            ":where(a){color:var(--accent);text-decoration:underline}" +
            ":where(code,kbd,pre,samp){font-family:var(--font-code-family)}"
    }

    fun css(
        palette: AidenPalette,
        dark: Boolean,
        uiFont: AidenHtmlPreviewUiFont = AidenHtmlPreviewUiFont.SYSTEM,
        codeFont: AidenHtmlPreviewCodeFont = AidenHtmlPreviewCodeFont.SF_MONO,
        bodySize: Float = 16f
    ): String = css(
        palette = palette,
        scheme = AidenVisualDocumentScheme.forDarkTheme(dark),
        uiFont = uiFont,
        codeFont = codeFont,
        bodySize = bodySize
    )

    /** `#RRGGBB` as CSS `rgb(r g b / alpha)`. */
    private fun rgb(hex: String, alpha: String): String {
        val clean = hex.removePrefix("#")
        val value = clean.toIntOrNull(16) ?: 0
        return "rgb(${(value shr 16) and 0xFF} ${(value shr 8) and 0xFF} ${value and 0xFF} / $alpha)"
    }

    private fun hex(color: Color): String {
        val r = (color.red * 255f + 0.5f).toInt().coerceIn(0, 255)
        val g = (color.green * 255f + 0.5f).toInt().coerceIn(0, 255)
        val b = (color.blue * 255f + 0.5f).toInt().coerceIn(0, 255)
        return String.format(Locale.US, "#%02X%02X%02X", r, g, b)
    }
}
