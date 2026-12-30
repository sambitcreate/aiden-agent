package sbtbiswas.AidenOnTheGo.features.chat

import android.annotation.SuppressLint
import android.content.Context
import android.net.Uri
import android.os.Message
import android.view.View
import android.webkit.GeolocationPermissions
import android.webkit.JsPromptResult
import android.webkit.JsResult
import android.webkit.PermissionRequest
import android.webkit.RenderProcessGoneDetail
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.w3c.dom.Element
import org.xml.sax.ErrorHandler
import org.xml.sax.InputSource
import org.xml.sax.SAXParseException
import org.xmlpull.v1.XmlPullParser
import org.xmlpull.v1.XmlPullParserFactory
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAnimatedFullScreenModal
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonBlock
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenModalDismiss
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import java.io.ByteArrayInputStream
import java.io.StringReader
import java.util.Base64
import javax.xml.parsers.DocumentBuilderFactory

/**
 * Draws a finished `svg` code block as a picture. The drawing is an `<img>` of the
 * source, so it runs no script and fetches nothing; the sandboxed preview's script
 * switch, network block, and CSP are belts and braces.
 */
object AidenSvgPreview {
    /** Bigger sources get no preview, so megabytes of path data never reach the parser or web view. */
    const val maximumSourceBytes = 1_048_576

    /** Maximum XML element nesting depth allowed before rejecting an SVG document. */
    const val MAX_XML_DEPTH = 256

    private const val SVG_NAMESPACE = "http://www.w3.org/2000/svg"

    /**
     * A closed fence (its source is final, even mid-reply) whose language is `svg`
     * and whose source is not blank and at most 1 MiB of UTF-8.
     */
    fun offersView(language: String?, source: String, isOpen: Boolean): Boolean {
        if (isOpen || language?.lowercase() != "svg") return false
        if (source.toByteArray(Charsets.UTF_8).size > maximumSourceBytes) return false
        return source.any { !it.isWhitespace() }
    }

    /**
     * The preview page for [source], or null when it is not a well-formed SVG document.
     * Parses the whole source, so call it off the main thread.
     */
    fun document(source: String): String? {
        if (source.length > maximumSourceBytes) return null
        if (source.toByteArray(Charsets.UTF_8).size > maximumSourceBytes) return null
        if (source.contains("<!DOCTYPE", ignoreCase = true)) return null
        val trimmed = source.trim()
        if (trimmed.isEmpty()) return null
        val root = parseRootElement(trimmed) ?: return null
        val name = root.localName ?: root.nodeName?.substringAfterLast(':')
        if (name != "svg") return null
        val namespace = root.namespaceURI?.takeIf { it.isNotEmpty() }
        val svg = when (namespace) {
            SVG_NAMESPACE -> trimmed
            null -> {
                val insertion = rootTagNameEnd(trimmed) ?: return null
                if (declaresDefaultNamespace(trimmed.substring(insertion))) return null
                trimmed.substring(0, insertion) + " xmlns=\"$SVG_NAMESPACE\"" + trimmed.substring(insertion)
            }
            else -> return null
        }
        val encoded = Base64.getEncoder().encodeToString(svg.toByteArray(Charsets.UTF_8))
        return SVG_PAGE_HEAD + encoded + SVG_PAGE_TAIL
    }

    private fun parseRootElement(source: String): Element? {
        if (!isWithinXmlDepthLimit(source)) return null
        return try {
            val factory = DocumentBuilderFactory.newInstance().apply {
                isNamespaceAware = true
                isValidating = false
                isExpandEntityReferences = false
                runCatching { setFeature("http://apache.org/xml/features/disallow-doctype-decl", true) }
                runCatching { setFeature("http://xml.org/sax/features/external-general-entities", false) }
                runCatching { setFeature("http://xml.org/sax/features/external-parameter-entities", false) }
                runCatching { setFeature("http://apache.org/xml/features/nonvalidating/load-external-dtd", false) }
                runCatching { setXIncludeAware(false) }
            }
            val builder = factory.newDocumentBuilder().apply {
                setEntityResolver { _, _ -> InputSource(StringReader("")) }
                setErrorHandler(ThrowingSaxErrorHandler)
            }
            val document = builder.parse(InputSource(StringReader(source)))
            if (document.doctype != null) null else document.documentElement
        } catch (_: Exception) {
            null
        }
    }

    /**
     * Pre-scans XML nesting depth iteratively before handing [source] to the
     * recursive DOM parser, rejecting deeply nested documents cleanly instead
     * of overflowing the stack.
     */
    internal fun isWithinXmlDepthLimit(source: String, maxDepth: Int = MAX_XML_DEPTH): Boolean {
        val parser = try {
            val factory = XmlPullParserFactory.newInstance().apply {
                isNamespaceAware = false
                isValidating = false
            }
            factory.newPullParser().apply {
                runCatching { setFeature(XmlPullParser.FEATURE_PROCESS_NAMESPACES, false) }
                runCatching { setFeature(XmlPullParser.FEATURE_PROCESS_DOCDECL, false) }
            }
        } catch (error: RuntimeException) {
            if (error.message?.contains("not mocked", ignoreCase = true) == true) {
                return isWithinXmlDepthLimitFallback(source, maxDepth)
            }
            return false
        } catch (_: Exception) {
            return false
        }

        return try {
            parser.setInput(StringReader(source))
            var depth = 0
            var eventType = parser.eventType
            while (eventType != XmlPullParser.END_DOCUMENT) {
                when (eventType) {
                    XmlPullParser.DOCDECL -> return false
                    XmlPullParser.START_TAG -> {
                        depth += 1
                        if (depth > maxDepth || parser.depth > maxDepth) return false
                    }
                    XmlPullParser.END_TAG -> {
                        depth -= 1
                        if (depth < 0) return false
                    }
                }
                eventType = parser.nextToken()
            }
            true
        } catch (_: Exception) {
            false
        }
    }

    /**
     * Non-recursive XML nesting depth scanner used only when running on host JVM
     * unit tests where `android.jar` stubs [XmlPullParserFactory].
     */
    internal fun isWithinXmlDepthLimitFallback(source: String, maxDepth: Int = MAX_XML_DEPTH): Boolean {
        var index = 0
        var depth = 0
        val length = source.length
        while (index < length) {
            val open = source.indexOf('<', index)
            if (open < 0) break
            when {
                source.startsWith("<!--", open) -> {
                    val end = source.indexOf("-->", open + 4)
                    if (end < 0) return false
                    index = end + 3
                }
                source.startsWith("<![CDATA[", open) -> {
                    val end = source.indexOf("]]>", open + 9)
                    if (end < 0) return false
                    index = end + 3
                }
                source.startsWith("<?", open) -> {
                    val end = source.indexOf("?>", open + 2)
                    if (end < 0) return false
                    index = end + 2
                }
                source.startsWith("<!", open) -> {
                    if (source.regionMatches(open, "<!DOCTYPE", 0, 9, ignoreCase = true)) return false
                    val end = source.indexOf('>', open + 2)
                    if (end < 0) return false
                    index = end + 1
                }
                source.startsWith("</", open) -> {
                    val end = source.indexOf('>', open + 2)
                    if (end < 0) return false
                    depth -= 1
                    if (depth < 0) return false
                    index = end + 1
                }
                else -> {
                    var cursor = open + 1
                    var quote: Char? = null
                    while (cursor < length) {
                        val ch = source[cursor]
                        if (quote != null) {
                            if (ch == quote) quote = null
                        } else if (ch == '"' || ch == '\'') {
                            quote = ch
                        } else if (ch == '>') {
                            break
                        }
                        cursor += 1
                    }
                    if (cursor >= length) return false
                    depth += 1
                    if (depth > maxDepth) return false
                    var prev = cursor - 1
                    while (prev > open && source[prev].isWhitespace()) prev -= 1
                    if (prev > open && source[prev] == '/') {
                        depth -= 1
                    }
                    index = cursor + 1
                }
            }
        }
        return true
    }

    private fun rootTagNameEnd(source: String): Int? {
        var index = 0
        while (index < source.length) {
            val open = source.indexOf('<', index)
            if (open < 0) return null
            when {
                source.startsWith("<!--", open) -> {
                    val end = source.indexOf("-->", open + 4)
                    if (end < 0) return null
                    index = end + 3
                }
                source.startsWith("<?", open) -> {
                    val end = source.indexOf("?>", open + 2)
                    if (end < 0) return null
                    index = end + 2
                }
                source.startsWith("<!", open) -> {
                    val end = source.indexOf('>', open + 2)
                    if (end < 0) return null
                    index = end + 1
                }
                else -> {
                    if (!source.startsWith("<svg", open)) return null
                    val nameEnd = open + 4
                    if (nameEnd >= source.length) return null
                    val next = source[nameEnd]
                    return if (next.isWhitespace() || next == '>' || next == '/') nameEnd else null
                }
            }
        }
        return null
    }

    private fun declaresDefaultNamespace(attributes: String): Boolean {
        var quote: Char? = null
        val tag = StringBuilder()
        for (char in attributes) {
            if (quote != null) {
                if (char == quote) quote = null
                tag.append(' ')
                continue
            }
            if (char == '>') break
            if (char == '"' || char == '\'') quote = char
            tag.append(char)
        }
        return Regex("""(^|\s)xmlns\s*=""").containsMatchIn(tag.toString())
    }

    private object ThrowingSaxErrorHandler : ErrorHandler {
        override fun warning(exception: SAXParseException) = Unit
        override fun error(exception: SAXParseException) {
            throw exception
        }

        override fun fatalError(exception: SAXParseException) {
            throw exception
        }
    }

    private const val SVG_PAGE_HEAD =
        "<!doctype html><html><head>" +
            "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">" +
            "<meta http-equiv=\"Content-Security-Policy\" content=\"" +
            "default-src 'none'; img-src data:; style-src 'unsafe-inline'; " +
            "script-src 'none'; connect-src 'none'; font-src 'none'; media-src 'none'; " +
            "frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'" +
            "\">" +
            "<style>" +
            "html,body{margin:0;background:transparent}" +
            "body{padding:16px}" +
            ".paper{background:#fff;border-radius:12px;padding:12px}" +
            "img{display:block;max-width:100%;height:auto;margin:0 auto}" +
            "</style></head><body>" +
            "<div class=\"paper\"><img src=\"data:image/svg+xml;base64,"

    private const val SVG_PAGE_TAIL = "\" alt=\"Drawing\"></div></body></html>"
}

private sealed interface SvgDocumentState {
    data object Loading : SvgDocumentState
    data class Ready(val html: String) : SvgDocumentState
    data object Failed : SvgDocumentState
}

/**
 * The sandboxed WebView showing [source] as an image, with loading and failure states.
 * JavaScript is off, file and content access are off, network loads are blocked, and
 * every subresource request other than the inline data image is refused.
 */
@Composable
fun AidenSvgPreviewWebView(
    source: String,
    palette: AidenPalette,
    modifier: Modifier = Modifier,
    scrollable: Boolean = true,
    zoomable: Boolean = false
) {
    var state by remember(source) { mutableStateOf<SvgDocumentState>(SvgDocumentState.Loading) }
    LaunchedEffect(source) {
        state = SvgDocumentState.Loading
        val html = withContext(Dispatchers.Default) { AidenSvgPreview.document(source) }
        state = if (html != null) SvgDocumentState.Ready(html) else SvgDocumentState.Failed
    }
    when (val current = state) {
        SvgDocumentState.Loading -> {
            val loadingDescription = stringResource(R.string.markdown_svg_loading)
            val reduceMotion = aidenReduceMotion()
            Box(
                modifier = modifier.semantics { contentDescription = loadingDescription },
                contentAlignment = Alignment.Center
            ) {
                AidenSkeletonBlock(
                    width = 120.dp,
                    height = 20.dp,
                    animate = !reduceMotion
                )
            }
        }
        is SvgDocumentState.Ready -> {
            key(current.html) {
                AndroidView(
                    factory = { context ->
                        createAidenSvgWebView(
                            context = context,
                            html = current.html,
                            scrollable = scrollable,
                            zoomable = zoomable,
                            onRendererGone = { state = SvgDocumentState.Failed }
                        )
                    },
                    modifier = modifier,
                    onRelease = { webView ->
                        webView.stopLoading()
                        webView.webChromeClient = null
                        webView.webViewClient = AidenSvgTeardownWebViewClient()
                        webView.removeAllViews()
                        webView.destroy()
                    }
                )
            }
        }
        SvgDocumentState.Failed -> {
            Box(modifier = modifier, contentAlignment = Alignment.Center) {
                Column(
                    modifier = Modifier.padding(24.dp),
                    verticalArrangement = Arrangement.Center,
                    horizontalAlignment = Alignment.CenterHorizontally
                ) {
                    Icon(
                        imageVector = Icons.Default.Warning,
                        contentDescription = null,
                        tint = palette.warning,
                        modifier = Modifier.size(22.dp)
                    )
                    Spacer(Modifier.height(8.dp))
                    Text(
                        text = stringResource(R.string.markdown_svg_failed),
                        style = MaterialTheme.typography.bodyMedium,
                        color = palette.foreground,
                        textAlign = TextAlign.Center
                    )
                }
            }
        }
    }
}

/** Full-screen drawing preview with a toggle between the drawing and its SVG source. */
@Composable
fun AidenSvgFullscreenDialog(
    source: String,
    palette: AidenPalette,
    onDismiss: () -> Unit
) {
    val reduceMotion = aidenReduceMotion()
    var showSource by rememberSaveable(source) { mutableStateOf(false) }
    AidenAnimatedFullScreenModal(onDismissRequest = onDismiss) {
        val dismissModal = LocalAidenModalDismiss.current ?: onDismiss
        Surface(modifier = Modifier.fillMaxSize(), color = palette.canvas) {
            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .windowInsetsPadding(WindowInsets.safeDrawing)
            ) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 8.dp, vertical = 4.dp),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    TextButton(onClick = dismissModal) {
                        Text(stringResource(R.string.action_done))
                    }
                    Text(
                        text = stringResource(R.string.markdown_svg_title),
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                        color = palette.foreground,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier
                            .weight(1f)
                            .padding(horizontal = 8.dp)
                    )
                    TextButton(
                        onClick = { showSource = !showSource },
                        modifier = Modifier.heightIn(min = 48.dp)
                    ) {
                        Text(
                            stringResource(
                                if (showSource) R.string.markdown_svg_preview else R.string.markdown_svg_code
                            )
                        )
                    }
                }
                AnimatedContent(
                    targetState = showSource,
                    transitionSpec = {
                        fadeIn(AidenMotion.nonSpatial(reduceMotion)) togetherWith
                            fadeOut(AidenMotion.nonSpatial(reduceMotion))
                    },
                    label = "svg_fullscreen_mode",
                    modifier = Modifier.fillMaxSize()
                ) { showingCode ->
                    if (showingCode) {
                        SelectionContainer(modifier = Modifier.fillMaxSize()) {
                            Box(
                                modifier = Modifier
                                    .fillMaxSize()
                                    .verticalScroll(rememberScrollState())
                                    .padding(16.dp)
                            ) {
                                Box(modifier = Modifier.horizontalScroll(rememberScrollState())) {
                                    Text(
                                        text = source,
                                        fontFamily = FontFamily.Monospace,
                                        fontSize = 13.sp,
                                        lineHeight = 18.sp,
                                        color = palette.foreground,
                                        softWrap = false
                                    )
                                }
                            }
                        }
                    } else {
                        AidenSvgPreviewWebView(
                            source = source,
                            palette = palette,
                            modifier = Modifier.fillMaxSize(),
                            scrollable = true,
                            zoomable = true
                        )
                    }
                }
            }
        }
    }
}

@SuppressLint("SetJavaScriptEnabled")
private fun createAidenSvgWebView(
    context: Context,
    html: String,
    scrollable: Boolean,
    zoomable: Boolean,
    onRendererGone: () -> Unit
): WebView = WebView(context).apply {
    settings.apply {
        // Scripts stay off: the page is a static image on white paper.
        javaScriptEnabled = false
        allowFileAccess = false
        allowContentAccess = false
        setSupportMultipleWindows(false)
        javaScriptCanOpenWindowsAutomatically = false
        domStorageEnabled = false
        mediaPlaybackRequiresUserGesture = true
        setGeolocationEnabled(false)
        blockNetworkLoads = true
        mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
        cacheMode = WebSettings.LOAD_NO_CACHE
        builtInZoomControls = zoomable
        displayZoomControls = false
        setSupportZoom(zoomable)
        if (zoomable) {
            useWideViewPort = true
            loadWithOverviewMode = true
        }
    }
    setBackgroundColor(android.graphics.Color.TRANSPARENT)
    webViewClient = AidenSvgWebViewClient(onRendererGone)
    webChromeClient = AidenSvgWebChromeClient()
    isVerticalScrollBarEnabled = scrollable
    isHorizontalScrollBarEnabled = scrollable
    overScrollMode = if (scrollable) View.OVER_SCROLL_IF_CONTENT_SCROLLS else View.OVER_SCROLL_NEVER
    loadDataWithBaseURL(null, html, "text/html", "utf-8", null)
}

/** Detached teardown client; it only needs the renderer-gone override lint requires. */
private class AidenSvgTeardownWebViewClient : WebViewClient() {
    override fun onRenderProcessGone(view: WebView?, detail: RenderProcessGoneDetail?): Boolean = true
}

/** Denies every navigation and every subresource request except the inline data image. */
private class AidenSvgWebViewClient(
    private val onRendererGone: () -> Unit
) : WebViewClient() {
    override fun shouldOverrideUrlLoading(view: WebView?, request: WebResourceRequest?): Boolean = true

    override fun shouldInterceptRequest(view: WebView?, request: WebResourceRequest?): WebResourceResponse? {
        val scheme = request?.url?.scheme?.lowercase()
        if (scheme == "data" || scheme == "about") return null
        return WebResourceResponse(
            "text/plain",
            "utf-8",
            403,
            "Forbidden",
            emptyMap(),
            ByteArrayInputStream(ByteArray(0))
        )
    }

    override fun onRenderProcessGone(view: WebView?, detail: RenderProcessGoneDetail?): Boolean {
        onRendererGone()
        return true
    }
}

/** Denies permissions, windows, file pickers, and JavaScript dialogs. */
private class AidenSvgWebChromeClient : WebChromeClient() {
    override fun onPermissionRequest(request: PermissionRequest?) {
        request?.deny()
    }

    override fun onGeolocationPermissionsShowPrompt(origin: String?, callback: GeolocationPermissions.Callback?) {
        callback?.invoke(origin, false, false)
    }

    override fun onCreateWindow(view: WebView?, isDialog: Boolean, isUserGesture: Boolean, resultMsg: Message?): Boolean =
        false

    override fun onShowFileChooser(
        webView: WebView?,
        filePathCallback: ValueCallback<Array<Uri>>?,
        fileChooserParams: WebChromeClient.FileChooserParams?
    ): Boolean {
        filePathCallback?.onReceiveValue(null)
        return true
    }

    override fun onJsAlert(view: WebView?, url: String?, message: String?, result: JsResult?): Boolean {
        result?.cancel()
        return true
    }

    override fun onJsConfirm(view: WebView?, url: String?, message: String?, result: JsResult?): Boolean {
        result?.cancel()
        return true
    }

    override fun onJsPrompt(
        view: WebView?,
        url: String?,
        message: String?,
        defaultValue: String?,
        result: JsPromptResult?
    ): Boolean {
        result?.cancel()
        return true
    }
}
