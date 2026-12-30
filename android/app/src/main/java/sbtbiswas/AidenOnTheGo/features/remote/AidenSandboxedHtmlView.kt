package sbtbiswas.AidenOnTheGo.features.remote

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Color
import android.net.Uri
import android.os.Message
import android.os.SystemClock
import android.view.MotionEvent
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
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.viewinterop.AndroidView
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature
import java.io.ByteArrayInputStream
import java.net.URI
import java.net.URLDecoder
import java.util.Locale

/**
 * What a preview page may navigate to. A preview shows the one document it was
 * handed: it never replaces it, never loads another page into a frame, and
 * only offers (never follows) a tapped https link.
 */
object AidenPreviewNavigation {
    sealed interface Decision {
        data object Allow : Decision
        data object Cancel : Decision

        /** A tapped https link without credentials; the caller asks first. */
        data class OfferLink(val url: String) : Decision

        /** A tapped in-page link; the caller scrolls to the element with this id. */
        data class Anchor(val id: String) : Decision
    }

    /** [isMainFrame] is null when the navigation would open a new window. */
    fun decision(
        url: String?,
        isMainFrame: Boolean?,
        isLinkTap: Boolean,
        hasLoaded: Boolean
    ): Decision {
        if (url == null) return Decision.Cancel
        if (isMainFrame == null) return tappedLink(url, isLinkTap)
        if (isMainFrame) {
            if (!hasLoaded) return if (url == "about:blank") Decision.Allow else Decision.Cancel
            if (!isLinkTap) return Decision.Cancel
            anchor(url)?.let { return Decision.Anchor(it) }
            return tappedLink(url, isLinkTap = true)
        }
        if (url == "about:blank" || url == "about:srcdoc") return Decision.Allow
        return tappedLink(url, isLinkTap)
    }

    private fun tappedLink(url: String, isLinkTap: Boolean): Decision {
        if (!isLinkTap) return Decision.Cancel
        val external = externalUrl(url) ?: return Decision.Cancel
        return Decision.OfferLink(external)
    }

    /**
     * An absolute `https:` URL (any scheme case) with a host and no user info,
     * or null. Whitespace, controls and Unicode format characters are refused.
     */
    fun externalUrl(raw: String): String? {
        if (raw.isEmpty() || raw.length > 2_048) return null
        if (raw.any { char ->
                char.isWhitespace() ||
                    Character.isISOControl(char) ||
                    Character.getType(char) == Character.FORMAT.toInt()
            }
        ) {
            return null
        }
        val uri = try {
            URI(raw)
        } catch (_: Exception) {
            return null
        }
        if (!uri.isAbsolute || !uri.scheme.equals("https", ignoreCase = true)) return null
        if (uri.rawUserInfo != null || uri.host.isNullOrEmpty()) return null
        return "https" + raw.substring(raw.indexOf(':'))
    }

    /**
     * `#notes` on the loaded document resolves to `about:blank#notes`, which
     * some paths hand over percent-encoded as `about:blank%23notes`.
     */
    fun anchor(url: String): String? {
        for (prefix in listOf("about:blank#", "about:blank%23")) {
            if (url.startsWith(prefix)) {
                val raw = url.drop(prefix.length)
                val name = try {
                    URLDecoder.decode(raw, Charsets.UTF_8.name())
                } catch (_: Exception) {
                    raw
                }
                return name.ifEmpty { null }
            }
        }
        return null
    }
}

/**
 * Decides whether a link offer may reach the person. A page with scripts on
 * can fake a link tap as often as it likes, so an offer is admitted only right
 * after a real tap, once per tap. A touch that travels more than [tapSlop] is
 * a scroll or drag, not a tap.
 *
 * A hardware keyboard, VoiceOver and Switch Control activate links without a
 * touch. While one of them may be in use, an offer is also admitted without a
 * tap, at most once per [touchlessInterval] and [touchlessLimit] times per
 * loaded document.
 */
class AidenLinkOfferGate {
    private var lastInteraction: Long? = null
    private var lastAdmitted: Long? = null
    private var touchlessAdmitted = 0
    private var touchStart: Pair<Float, Float>? = null
    private var touchTravelledTooFar = false

    fun touchBegan(x: Float, y: Float) {
        touchStart = x to y
        touchTravelledTooFar = false
    }

    fun touchMoved(x: Float, y: Float) {
        val start = touchStart ?: return
        val dx = x - start.first
        val dy = y - start.second
        if (dx * dx + dy * dy > TAP_SLOP * TAP_SLOP) {
            touchTravelledTooFar = true
        }
    }

    /** Returns whether the touch counted as a tap. */
    fun touchEnded(x: Float, y: Float, timeMillis: Long): Boolean {
        touchMoved(x, y)
        val hadStart = touchStart != null
        val travelledTooFar = touchTravelledTooFar
        touchCancelled()
        if (!hadStart || travelledTooFar) return false
        userInteracted(timeMillis)
        return true
    }

    fun touchCancelled() {
        touchStart = null
        touchTravelledTooFar = false
    }

    /** A tap on the preview ended. */
    fun userInteracted(timeMillis: Long) {
        lastInteraction = timeMillis
    }

    /** A new document loaded; its touchless allowance starts over. */
    fun documentDidLoad() {
        touchlessAdmitted = 0
        lastInteraction = null
    }

    fun admit(timeMillis: Long, touchlessActivationPossible: Boolean = false): Boolean {
        val interaction = lastInteraction
        if (interaction != null) {
            val elapsed = timeMillis - interaction
            if (elapsed in 0..INTERACTION_WINDOW_MILLIS) {
                lastInteraction = null
                lastAdmitted = timeMillis
                return true
            }
        }
        if (!touchlessActivationPossible || touchlessAdmitted >= TOUCHLESS_LIMIT) return false
        val admitted = lastAdmitted
        if (admitted != null && timeMillis - admitted < TOUCHLESS_INTERVAL_MILLIS) return false
        touchlessAdmitted += 1
        lastAdmitted = timeMillis
        return true
    }

    companion object {
        const val INTERACTION_WINDOW_MILLIS = 1_000L
        const val TAP_SLOP = 10f
        const val TOUCHLESS_INTERVAL_MILLIS = 2_000L
        const val TOUCHLESS_LIMIT = 3
    }
}

/** Decides what to do when a WebView renderer dies. */
class AidenWebContentRecovery {
    enum class Action { RELOAD, FAIL }

    private var lastReloadAt: Long? = null

    fun processDidTerminate(nowMillis: Long): Action {
        val last = lastReloadAt
        if (last != null && nowMillis - last < CRASH_LOOP_WINDOW_MILLIS) return Action.FAIL
        lastReloadAt = nowMillis
        return Action.RELOAD
    }

    /** A different document starts loading; forget the previous page's crash history. */
    fun newDocument() {
        lastReloadAt = null
    }

    companion object {
        const val CRASH_LOOP_WINDOW_MILLIS = 15_000L
    }
}

/** Which subresource schemes a sandboxed preview may load. Everything else is refused. */
object AidenPreviewNetworkBlock {
    private val ALLOWED_SCHEMES = setOf("data", "blob", "about")

    fun isAllowedSubresourceScheme(scheme: String?): Boolean =
        scheme != null && scheme.lowercase(Locale.ROOT) in ALLOWED_SCHEMES
}

/**
 * The document the sandboxed WebView loads: the page's own HTML with a CSP
 * meta tag, optional Aiden theme and viewport meta inserted before any page
 * content (after an optional BOM, leading whitespace and doctype), and WebRTC
 * removed before the page's scripts run.
 */
object AidenSandboxedHtmlDocument {
    const val THEME_STYLE_ID = "aiden-preview-theme"

    const val WEB_RTC_REMOVAL_SCRIPT = """
for (const name of ['RTCPeerConnection', 'webkitRTCPeerConnection', 'RTCDataChannel', 'WebTransport']) {
  try { delete window[name]; } catch (_) {}
}
"""

    /**
     * `default-src 'none'` blocks every network and media load. Inline styles,
     * data/blob images and data fonts stay available so a self-contained page
     * renders. Inline scripts are allowed only for interactive pages; static
     * previews disable scripts altogether.
     */
    fun csp(allowsScripts: Boolean): String =
        "default-src 'none'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; " +
            "script-src ${if (allowsScripts) "'unsafe-inline'" else "'none'"}; " +
            "base-uri 'none'; form-action 'none'; object-src 'none'; frame-ancestors 'none'"

    fun prepare(html: String, themeCSS: String?, allowsScripts: Boolean): String {
        val markup = buildString {
            append("<meta http-equiv=\"Content-Security-Policy\" content=\"")
            append(csp(allowsScripts))
            append("\">")
            if (themeCSS != null) {
                append("<style id=\"")
                append(THEME_STYLE_ID)
                append("\">")
                append(themeCSS.replace("</style", "<\\/style", ignoreCase = true))
                append("</style>")
            }
            if (!VIEWPORT_META.containsMatchIn(html)) {
                append("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">")
            }
            if (allowsScripts) {
                append("<script id=\"aiden-preview-no-webrtc\">")
                append(WEB_RTC_REMOVAL_SCRIPT)
                append("</script>")
            }
        }
        return injectIntoHead(html, markup)
    }

    /**
     * Prepends [markup] right after an optional BOM, leading whitespace and doctype,
     * before any comment, `<head>`, body, raw-text element or script the page can
     * contain. The HTML parser puts the preamble in the implicit head before the
     * page's own markup runs, so fake `<head>` text inside comments, attributes,
     * `<title>` or `<textarea>` cannot move or suppress it.
     */
    private fun injectIntoHead(html: String, markup: String): String {
        val index = preambleIndex(html)
        return html.substring(0, index) + markup + html.substring(index)
    }

    private fun preambleIndex(html: String): Int {
        var index = 0
        if (index < html.length && html[index] == '\uFEFF') index += 1
        while (index < html.length && html[index].isWhitespace()) index += 1
        if (!html.regionMatches(index, "<!doctype", 0, "<!doctype".length, ignoreCase = true)) {
            return index
        }
        var quote: Char? = null
        var cursor = index + "<!doctype".length
        while (cursor < html.length) {
            val character = html[cursor]
            if (quote != null) {
                if (character == quote) quote = null
            } else {
                when (character) {
                    '"', '\'' -> quote = character
                    '>' -> return cursor + 1
                }
            }
            cursor += 1
        }
        return index
    }

    private val VIEWPORT_META = Regex(
        "<meta\\b[^>]*\\bname\\s*=\\s*[\"']?\\s*viewport\\b",
        RegexOption.IGNORE_CASE
    )
}

/** Whether this device's WebView supports document-start script injection across child frames. */
internal fun aidenSandboxedHtmlDocumentStartScriptSupported(): Boolean =
    runCatching { WebViewFeature.isFeatureSupported(WebViewFeature.DOCUMENT_START_SCRIPT) }.getOrDefault(false)

/**
 * Interactive previews may enable JavaScript only when the device's WebView can
 * inject the WebRTC/network hardening script at document-start across all frames
 * (including child `about:blank` iframes). Otherwise fall back to scripts off.
 */
internal fun aidenSandboxedHtmlEffectiveAllowsScripts(
    allowsScripts: Boolean,
    documentStartScriptSupported: Boolean = aidenSandboxedHtmlDocumentStartScriptSupported()
): Boolean = allowsScripts && documentStartScriptSupported

/**
 * A locked-down Android [WebView] for previewing an HTML string: nothing on
 * disk, no network, no file/content access, no windows, no dialogs and no
 * external navigation. It stays transparent until the page finishes, so a
 * dark page never flashes white. Callers reload by changing [reloadKey].
 *
 * [allowsScripts] should be true only for interactive pages (the workspace
 * artifact viewer and workspace file previews); static pages keep scripts off.
 * When [allowsScripts] is true, JavaScript is enabled only if the device's
 * WebView supports [WebViewFeature.DOCUMENT_START_SCRIPT] so the hardening
 * script runs in child `about:blank` iframes too; otherwise scripts stay off.
 * Tapped `https:` links are offered through [onLinkOffer] and never followed
 * by the WebView itself.
 */
@SuppressLint("SetJavaScriptEnabled")
@Suppress("DEPRECATION")
@Composable
fun AidenSandboxedHtmlView(
    html: String,
    allowsScripts: Boolean,
    themeCSS: String?,
    modifier: Modifier = Modifier,
    scrolls: Boolean = true,
    reloadKey: Int = 0,
    onLinkOffer: (String) -> Unit = {},
    onFailure: () -> Unit = {},
    onLoaded: () -> Unit = {}
) {
    val currentOnLinkOffer by rememberUpdatedState(onLinkOffer)
    val currentOnFailure by rememberUpdatedState(onFailure)
    val currentOnLoaded by rememberUpdatedState(onLoaded)
    val documentStartScriptSupported = remember { aidenSandboxedHtmlDocumentStartScriptSupported() }
    val effectiveAllowsScripts = aidenSandboxedHtmlEffectiveAllowsScripts(
        allowsScripts = allowsScripts,
        documentStartScriptSupported = documentStartScriptSupported
    )
    val prepared = remember(html, themeCSS, effectiveAllowsScripts) {
        AidenSandboxedHtmlDocument.prepare(html, themeCSS, effectiveAllowsScripts)
    }
    val recovery = remember(html, themeCSS, effectiveAllowsScripts, reloadKey) { AidenWebContentRecovery() }
    var rendererGeneration by remember(html, themeCSS, effectiveAllowsScripts, reloadKey) { mutableIntStateOf(0) }
    val clock = remember { { SystemClock.elapsedRealtime() } }

    key(prepared, effectiveAllowsScripts, rendererGeneration, reloadKey) {
        AndroidView(
            factory = { context ->
                val gate = AidenLinkOfferGate().apply { documentDidLoad() }
                val webView = AidenSandboxedWebView(context, gate, clock).apply {
                    val scriptsEnabled = if (
                        effectiveAllowsScripts &&
                        WebViewFeature.isFeatureSupported(WebViewFeature.DOCUMENT_START_SCRIPT)
                    ) {
                        WebViewCompat.addDocumentStartJavaScript(
                            this,
                            AidenSandboxedHtmlDocument.WEB_RTC_REMOVAL_SCRIPT,
                            setOf("*")
                        )
                        true
                    } else {
                        false
                    }
                    settings.apply {
                        javaScriptEnabled = scriptsEnabled
                        allowFileAccess = false
                        allowContentAccess = false
                        allowFileAccessFromFileURLs = false
                        allowUniversalAccessFromFileURLs = false
                        blockNetworkLoads = true
                        setSupportMultipleWindows(false)
                        javaScriptCanOpenWindowsAutomatically = false
                        mediaPlaybackRequiresUserGesture = true
                        domStorageEnabled = false
                        databaseEnabled = false
                        setGeolocationEnabled(false)
                        cacheMode = WebSettings.LOAD_NO_CACHE
                        mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
                        builtInZoomControls = false
                        displayZoomControls = false
                    }
                    setBackgroundColor(Color.TRANSPARENT)
                    alpha = 0f
                    isVerticalScrollBarEnabled = scrolls
                    isHorizontalScrollBarEnabled = scrolls
                    overScrollMode = if (scrolls) {
                        android.view.View.OVER_SCROLL_ALWAYS
                    } else {
                        android.view.View.OVER_SCROLL_NEVER
                    }
                    webChromeClient = AidenSandboxedWebChromeClient()
                    webViewClient = AidenSandboxedWebViewClient(
                        gate = gate,
                        clock = clock,
                        touchlessActivationPossible = {
                            val manager = context.getSystemService(Context.ACCESSIBILITY_SERVICE)
                                    as? android.view.accessibility.AccessibilityManager
                            val touchExploration = manager?.isEnabled == true && manager.isTouchExplorationEnabled
                            val keyboard = context.resources.configuration.keyboard !=
                                android.content.res.Configuration.KEYBOARD_NOKEYS
                            touchlessActivationPossibleDefault(touchExploration, keyboard)
                        },
                        onLinkOffer = { currentOnLinkOffer(it) },
                        onFailure = { currentOnFailure() },
                        onLoaded = { currentOnLoaded() },
                        onRendererGone = {
                            when (recovery.processDidTerminate(clock())) {
                                AidenWebContentRecovery.Action.RELOAD -> rendererGeneration += 1
                                AidenWebContentRecovery.Action.FAIL -> currentOnFailure()
                            }
                        }
                    )
                    loadDataWithBaseURL(null, prepared, "text/html", "utf-8", null)
                }
                webView
            },
            modifier = modifier,
            onRelease = { webView ->
                webView.stopLoading()
                webView.webViewClient = AidenDetachedWebViewClient()
                webView.webChromeClient = null
                webView.removeAllViews()
                webView.destroy()
            }
        )
    }
}

/** Touchless activation is possible when accessibility exploration or a hardware keyboard is present. */
internal fun touchlessActivationPossibleDefault(touchExploration: Boolean, hardwareKeyboard: Boolean): Boolean =
    touchExploration || hardwareKeyboard

/**
 * Tracks touches so the link gate can distinguish a real tap from a scroll or
 * drag before WebView's gesture handler sees the touch.
 */
@SuppressLint("ViewConstructor")
private class AidenSandboxedWebView(
    context: Context,
    private val linkGate: AidenLinkOfferGate,
    private val clock: () -> Long
) : WebView(context) {
    override fun dispatchTouchEvent(event: MotionEvent): Boolean {
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                if (event.pointerCount == 1) linkGate.touchBegan(event.x, event.y) else linkGate.touchCancelled()
            }
            MotionEvent.ACTION_MOVE -> {
                if (event.pointerCount == 1) linkGate.touchMoved(event.x, event.y) else linkGate.touchCancelled()
            }
            MotionEvent.ACTION_UP -> {
                if (event.pointerCount == 1) {
                    linkGate.touchEnded(event.x, event.y, clock())
                } else {
                    linkGate.touchCancelled()
                }
            }
            MotionEvent.ACTION_CANCEL, MotionEvent.ACTION_POINTER_DOWN -> linkGate.touchCancelled()
        }
        return super.dispatchTouchEvent(event)
    }
}

private class AidenSandboxedWebViewClient(
    private val gate: AidenLinkOfferGate,
    private val clock: () -> Long,
    private val touchlessActivationPossible: () -> Boolean,
    private val onLinkOffer: (String) -> Unit,
    private val onFailure: () -> Unit,
    private val onLoaded: () -> Unit,
    private val onRendererGone: () -> Unit
) : WebViewClient() {
    private var hasLoadedDocument = false
    private var failed = false

    override fun shouldOverrideUrlLoading(view: WebView?, request: WebResourceRequest?): Boolean {
        val url = request?.url?.toString()
        val isMainFrame = request?.isForMainFrame
        val isLinkTap = request?.hasGesture() == true
        when (val decision = AidenPreviewNavigation.decision(url, isMainFrame, isLinkTap, hasLoadedDocument)) {
            AidenPreviewNavigation.Decision.Allow -> {
                if (isMainFrame == true) hasLoadedDocument = true
                return false
            }
            AidenPreviewNavigation.Decision.Cancel -> return true
            is AidenPreviewNavigation.Decision.OfferLink -> {
                if (gate.admit(clock(), touchlessActivationPossible())) onLinkOffer(decision.url)
                return true
            }
            is AidenPreviewNavigation.Decision.Anchor -> {
                scrollToAnchor(view, decision.id)
                return true
            }
        }
    }

    private fun scrollToAnchor(view: WebView?, name: String) {
        val quoted = org.json.JSONObject.quote(name)
        view?.evaluateJavascript(
            "(document.getElementById($quoted) ?? document.getElementsByName($quoted)[0])?.scrollIntoView()",
            null
        )
    }

    override fun shouldInterceptRequest(view: WebView?, request: WebResourceRequest?): WebResourceResponse? {
        val scheme = request?.url?.scheme
        if (AidenPreviewNetworkBlock.isAllowedSubresourceScheme(scheme)) return null
        return WebResourceResponse(
            "text/plain",
            "utf-8",
            403,
            "Forbidden",
            emptyMap(),
            ByteArrayInputStream(ByteArray(0))
        )
    }

    override fun onPageFinished(view: WebView?, url: String?) {
        super.onPageFinished(view, url)
        if (failed) return
        hasLoadedDocument = true
        view?.alpha = 1f
        onLoaded()
    }

    override fun onReceivedError(view: WebView?, request: WebResourceRequest?, error: android.webkit.WebResourceError?) {
        super.onReceivedError(view, request, error)
        if (request?.isForMainFrame == true) {
            failed = true
            onFailure()
        }
    }

    override fun onRenderProcessGone(view: WebView?, detail: RenderProcessGoneDetail?): Boolean {
        onRendererGone()
        return true
    }
}

/** A no-op client that keeps a released WebView from crashing if its renderer dies during teardown. */
private class AidenDetachedWebViewClient : WebViewClient() {
    override fun onRenderProcessGone(view: WebView?, detail: RenderProcessGoneDetail?): Boolean = true
}

/** Denies permissions, windows, file pickers, geolocation and JavaScript dialogs. */
private class AidenSandboxedWebChromeClient : WebChromeClient() {
    override fun onPermissionRequest(request: PermissionRequest?) {
        request?.deny()
    }

    override fun onGeolocationPermissionsShowPrompt(origin: String?, callback: GeolocationPermissions.Callback?) {
        callback?.invoke(origin, false, false)
    }

    override fun onCreateWindow(view: WebView?, isDialog: Boolean, isUserGesture: Boolean, resultMsg: Message?): Boolean = false

    override fun onShowFileChooser(
        webView: WebView?,
        filePathCallback: ValueCallback<Array<Uri>>?,
        fileChooserParams: FileChooserParams?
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
