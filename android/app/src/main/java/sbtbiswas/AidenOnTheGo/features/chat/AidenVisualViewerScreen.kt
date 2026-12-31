package sbtbiswas.AidenOnTheGo.features.chat

import android.annotation.SuppressLint
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Message
import android.os.SystemClock
import android.view.Choreographer
import android.os.Bundle
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.accessibility.AccessibilityNodeInfo
import android.view.accessibility.AccessibilityNodeProvider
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
import androidx.core.net.toUri
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Image
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.models.AidenChatVisual
import sbtbiswas.AidenOnTheGo.models.AidenMessageAttachment
import sbtbiswas.AidenOnTheGo.models.AidenVisualDocumentRequest
import sbtbiswas.AidenOnTheGo.models.AidenVisualDocumentScheme
import sbtbiswas.AidenOnTheGo.persistence.AidenVisualDocumentCache
import sbtbiswas.AidenOnTheGo.persistence.AidenVisualDocumentKey
import sbtbiswas.AidenOnTheGo.persistence.AidenVisualDocumentLoad
import sbtbiswas.AidenOnTheGo.persistence.AidenVisualDocumentLoader
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAnimatedDialog
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAnimatedFullScreenModal
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogConfirmButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogDismissButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenPrimaryButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTonalButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenModalDismiss
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import java.io.ByteArrayInputStream

/** A visual the user tapped, with the snapshot the viewer can fall back to. */
@Immutable
data class AidenVisualViewerRequest(
    val visual: AidenChatVisual,
    val snapshot: AidenMessageAttachment?
)

private sealed interface AidenVisualViewerContent {
    data object Loading : AidenVisualViewerContent
    data class Document(val html: String, val stale: Boolean) : AidenVisualViewerContent
    data class Failed(val unavailable: Boolean) : AidenVisualViewerContent
}

/** The single name the viewer page posts to (`window.AidenVisualBridge.postMessage`). */
private const val AIDEN_VISUAL_BRIDGE_NAME = "AidenVisualBridge"

/** Without a `ready` message the indicator still clears, so a quiet page is never hidden. */
private const val READY_FALLBACK_MILLIS = 4_000L

/** Duration for the WebView fade-in once the page reports ready. */
private const val VISUAL_READY_FADE_MILLIS = 200

/**
 * A visual opened full screen (contract revision 35). The Mac's self-contained
 * viewer page runs in a locked-down [WebView]: JavaScript on, no file, content,
 * storage, window or navigation access, and one message channel, which only ever
 * asks native to confirm a follow-up or a link. When the Mac cannot be reached the
 * last cached copy is shown with a note that it may be out of date.
 */
@Composable
internal fun AidenVisualViewerScreen(
    request: AidenVisualViewerRequest,
    chatId: String,
    hostIdentity: String,
    cache: AidenVisualDocumentCache,
    fetch: suspend (visualId: String, scheme: AidenVisualDocumentScheme, theme: String) -> String,
    onShowImage: (() -> Unit)?,
    /** Appends a confirmed follow-up to the composer and closes; null ignores prompts (read-only). */
    onAddToMessage: ((String) -> Unit)?,
    onDismiss: () -> Unit
) {
    val palette = AidenTheme.palette
    val scheme = AidenVisualDocumentScheme.forDarkTheme(palette.isDark)
    val theme = AidenVisualDocumentRequest.themeId(AidenTheme.config.preset)
    val context = LocalContext.current
    val currentFetch by rememberUpdatedState(fetch)
    val visualId = request.visual.id

    var content by remember(visualId) { mutableStateOf<AidenVisualViewerContent>(AidenVisualViewerContent.Loading) }
    var ready by remember(visualId) { mutableStateOf(false) }
    var attempt by remember(visualId) { mutableIntStateOf(0) }
    var rendererGeneration by remember(visualId) { mutableIntStateOf(0) }
    var rendererGone by remember(visualId) { mutableStateOf(false) }
    var pendingPrompt by remember(visualId) { mutableStateOf<String?>(null) }
    var lastShownPrompt by remember(visualId) { mutableStateOf<String?>(null) }
    var pendingUrl by remember(visualId) { mutableStateOf<String?>(null) }
    val throttle = remember(visualId) { AidenVisualBridgeThrottle { SystemClock.elapsedRealtime() } }

    LaunchedEffect(visualId, scheme, theme, attempt) {
        content = AidenVisualViewerContent.Loading
        ready = false
        rendererGone = false
        pendingPrompt = null
        val key = AidenVisualDocumentKey(hostIdentity, chatId, visualId, scheme.wire, theme)
        val loader = AidenVisualDocumentLoader(
            cache = cache,
            fetch = { currentFetch(visualId, scheme, theme) }
        )
        content = when (val result = withContext(Dispatchers.IO) { loader.load(key) }) {
            is AidenVisualDocumentLoad.Fresh -> AidenVisualViewerContent.Document(result.html, stale = false)
            is AidenVisualDocumentLoad.Cached -> AidenVisualViewerContent.Document(result.html, stale = true)
            is AidenVisualDocumentLoad.Failed -> AidenVisualViewerContent.Failed(result.unavailable)
        }
    }
    LaunchedEffect(content, rendererGeneration) {
        if (content is AidenVisualViewerContent.Document) {
            delay(READY_FALLBACK_MILLIS)
            ready = true
        }
    }

    val onBridgeMessage: (AidenVisualBridgeMessage) -> Unit = { message ->
        when (message) {
            AidenVisualBridgeMessage.Ready -> {
                ready = true
            }
            is AidenVisualBridgeMessage.Prompt -> {
                // A newer prompt replaces one still waiting for an answer.
                if (onAddToMessage != null && throttle.tryAcquire()) {
                    pendingPrompt = message.text
                    lastShownPrompt = message.text
                }
            }
            is AidenVisualBridgeMessage.OpenUrl -> {
                if (throttle.tryAcquire()) pendingUrl = message.url
            }
            // Full screen, the page scrolls inside the viewer.
            is AidenVisualBridgeMessage.Resize -> Unit
        }
        Unit
    }

    val reduceMotion = aidenReduceMotion()

    AidenAnimatedFullScreenModal(onDismissRequest = onDismiss) {
        val dismissModal = LocalAidenModalDismiss.current ?: onDismiss
        Surface(color = palette.canvas, contentColor = palette.foreground, modifier = Modifier.fillMaxSize()) {
            Column(modifier = Modifier.fillMaxSize().systemBarsPadding()) {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(horizontal = 4.dp, vertical = 4.dp),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    IconButton(onClick = dismissModal) {
                        Icon(Icons.Default.Close, contentDescription = stringResource(R.string.chat_visual_viewer_close))
                    }
                    Text(
                        text = request.visual.title,
                        style = MaterialTheme.typography.titleMedium,
                        color = palette.foreground,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier
                            .weight(1f)
                            .padding(horizontal = 8.dp)
                            .semantics { heading() }
                    )
                    if (onShowImage != null) {
                        IconButton(onClick = onShowImage) {
                            Icon(Icons.Default.Image, contentDescription = stringResource(R.string.chat_visual_viewer_show_image))
                        }
                    }
                }

                val current = content
                AnimatedVisibility(
                    visible = current is AidenVisualViewerContent.Document && current.stale,
                    enter = fadeIn(AidenMotion.nonSpatial(reduceMotion)) + expandVertically(AidenMotion.short(reduceMotion)),
                    exit = fadeOut(AidenMotion.nonSpatial(reduceMotion)) + shrinkVertically(AidenMotion.short(reduceMotion))
                ) {
                    AidenVisualViewerNotice(
                        text = stringResource(R.string.chat_visual_viewer_stale),
                        onRetry = { attempt++ }
                    )
                }

                Box(modifier = Modifier.weight(1f).fillMaxWidth()) {
                    when {
                        current is AidenVisualViewerContent.Failed -> AidenVisualViewerMessage(
                            text = stringResource(
                                if (current.unavailable) R.string.chat_visual_viewer_unavailable
                                else R.string.chat_visual_viewer_failed
                            ),
                            onRetry = { attempt++ },
                            onViewImage = onShowImage
                        )
                        current is AidenVisualViewerContent.Document && rendererGone -> AidenVisualViewerMessage(
                            text = stringResource(R.string.chat_visual_viewer_stopped),
                            onRetry = {
                                rendererGone = false
                                ready = false
                                rendererGeneration++
                            },
                            onViewImage = onShowImage
                        )
                        current is AidenVisualViewerContent.Document -> key(current.html, rendererGeneration) {
                            val webViewAlpha by animateFloatAsState(
                                targetValue = if (ready) 1f else 0f,
                                animationSpec = if (reduceMotion) snap() else tween(
                                    durationMillis = VISUAL_READY_FADE_MILLIS,
                                    easing = FastOutSlowInEasing
                                ),
                                label = "visual_viewer_webview_alpha"
                            )
                            AidenVisualWebView(
                                html = current.html,
                                onMessage = onBridgeMessage,
                                onRendererGone = { rendererGone = true },
                                modifier = Modifier
                                    .fillMaxSize()
                                    .graphicsLayer { alpha = webViewAlpha }
                            )
                        }
                    }
                    val loading = current is AidenVisualViewerContent.Loading ||
                        (current is AidenVisualViewerContent.Document && !rendererGone && !ready)
                    androidx.compose.animation.AnimatedVisibility(
                        visible = loading,
                        enter = fadeIn(AidenMotion.nonSpatial(reduceMotion)),
                        exit = fadeOut(AidenMotion.nonSpatial(reduceMotion)),
                        modifier = Modifier.align(Alignment.Center)
                    ) {
                        val loadingLabel = stringResource(R.string.chat_visual_viewer_loading)
                        CircularProgressIndicator(
                            color = palette.secondary,
                            modifier = Modifier
                                .size(28.dp)
                                .semantics { contentDescription = loadingLabel }
                        )
                    }
                }

                AnimatedVisibility(
                    visible = pendingPrompt != null,
                    enter = if (reduceMotion) fadeIn(snap()) else {
                        slideInVertically(tween(VISUAL_READY_FADE_MILLIS, easing = FastOutSlowInEasing)) { it } +
                            fadeIn(tween(VISUAL_READY_FADE_MILLIS, easing = FastOutSlowInEasing))
                    },
                    exit = if (reduceMotion) fadeOut(snap()) else {
                        slideOutVertically(tween(VISUAL_READY_FADE_MILLIS, easing = FastOutSlowInEasing)) { it } +
                            fadeOut(tween(VISUAL_READY_FADE_MILLIS, easing = FastOutSlowInEasing))
                    }
                ) {
                    val promptText = pendingPrompt ?: lastShownPrompt
                    if (promptText != null) {
                        AidenVisualPromptCard(
                            prompt = promptText,
                            onDismiss = { pendingPrompt = null },
                            onAdd = {
                                pendingPrompt = null
                                onAddToMessage?.invoke(promptText)
                            },
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 12.dp, vertical = 8.dp)
                        )
                    }
                }
            }
        }

        pendingUrl?.let { url ->
            AidenVisualLinkDialog(
                url = url,
                onOpen = {
                    pendingUrl = null
                    openAidenVisualLink(context, url)
                },
                onDismiss = { pendingUrl = null }
            )
        }
    }
}

/**
 * A follow-up a visual suggests, quoted for the person to add to the composer
 * or dismiss. It is never sent by itself.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun AidenVisualPromptDialog(prompt: String, onAdd: () -> Unit, onDismiss: () -> Unit) {
    val palette = AidenTheme.palette
    AidenAnimatedDialog(onDismissRequest = onDismiss) {
        val dismissModal = LocalAidenModalDismiss.current ?: onDismiss
        Surface(
            shape = AidenShape.Dialog,
            color = palette.raised,
            contentColor = palette.foreground,
            tonalElevation = 6.dp,
            shadowElevation = 8.dp,
            modifier = Modifier.fillMaxWidth()
        ) {
            Column(
                modifier = Modifier.padding(24.dp),
                verticalArrangement = Arrangement.spacedBy(16.dp)
            ) {
                Text(
                    text = stringResource(R.string.chat_visual_prompt_title),
                    style = MaterialTheme.typography.headlineSmall,
                    color = palette.foreground
                )
                Column(
                    modifier = Modifier.heightIn(max = 280.dp).verticalScroll(rememberScrollState()),
                    verticalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    Text(
                        text = stringResource(R.string.chat_visual_prompt_body),
                        style = MaterialTheme.typography.bodyMedium,
                        color = palette.secondary
                    )
                    Text(
                        text = stringResource(R.string.chat_visual_prompt_quote, prompt),
                        style = MaterialTheme.typography.bodyLarge,
                        color = palette.foreground
                    )
                }
                FlowRow(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
                    verticalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    AidenDialogDismissButton(text = stringResource(R.string.chat_visual_prompt_dismiss), onClick = dismissModal)
                    AidenDialogConfirmButton(text = stringResource(R.string.chat_visual_prompt_add), onClick = onAdd)
                }
            }
        }
    }
}

/** A link a visual asks to open; it opens in the browser only after the person agrees. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun AidenVisualLinkDialog(url: String, onOpen: () -> Unit, onDismiss: () -> Unit) {
    val palette = AidenTheme.palette
    AidenAnimatedDialog(onDismissRequest = onDismiss) {
        val dismissModal = LocalAidenModalDismiss.current ?: onDismiss
        Surface(
            shape = AidenShape.Dialog,
            color = palette.raised,
            contentColor = palette.foreground,
            tonalElevation = 6.dp,
            shadowElevation = 8.dp,
            modifier = Modifier.fillMaxWidth()
        ) {
            Column(
                modifier = Modifier.padding(24.dp),
                verticalArrangement = Arrangement.spacedBy(16.dp)
            ) {
                Text(
                    text = stringResource(R.string.chat_visual_link_title),
                    style = MaterialTheme.typography.headlineSmall,
                    color = palette.foreground
                )
                Text(
                    text = url,
                    style = MaterialTheme.typography.bodyMedium,
                    color = palette.secondary,
                    maxLines = 6,
                    overflow = TextOverflow.Ellipsis
                )
                FlowRow(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
                    verticalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    AidenDialogDismissButton(onClick = dismissModal)
                    AidenDialogConfirmButton(text = stringResource(R.string.chat_visual_link_open), onClick = onOpen)
                }
            }
        }
    }
}

@Composable
private fun AidenVisualViewerNotice(text: String, onRetry: () -> Unit) {
    val palette = AidenTheme.palette
    Surface(
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        shape = MaterialTheme.shapes.medium,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 4.dp)
    ) {
        Row(
            modifier = Modifier.padding(start = 12.dp, end = 4.dp, top = 4.dp, bottom = 4.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Text(
                text = text,
                style = MaterialTheme.typography.bodySmall,
                color = palette.secondary,
                modifier = Modifier
                    .weight(1f)
                    .semantics { liveRegion = LiveRegionMode.Polite }
            )
            AidenTonalButton(text = stringResource(R.string.action_retry), onClick = onRetry)
        }
    }
}

/**
 * Non-blocking bottom card for a follow-up prompt suggested by the interactive visual,
 * matching iOS `AidenVisualPromptCard`. Nothing is sent automatically.
 */
@Composable
internal fun AidenVisualPromptCard(
    prompt: String,
    onDismiss: () -> Unit,
    onAdd: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val cardTitle = stringResource(R.string.chat_visual_prompt_suggested)
    Surface(
        color = palette.raised,
        contentColor = palette.foreground,
        shape = RoundedCornerShape(18.dp),
        tonalElevation = 6.dp,
        shadowElevation = 6.dp,
        modifier = modifier
    ) {
        Column(
            verticalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier.padding(14.dp)
        ) {
            Text(
                text = cardTitle,
                style = MaterialTheme.typography.labelMedium,
                fontWeight = FontWeight.SemiBold,
                color = palette.secondary
            )
            Text(
                text = prompt,
                style = MaterialTheme.typography.bodyMedium,
                color = palette.foreground,
                maxLines = 6,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.fillMaxWidth()
            )
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.fillMaxWidth()
            ) {
                Spacer(modifier = Modifier.weight(1f))
                TextButton(
                    onClick = onDismiss,
                    modifier = Modifier.heightIn(min = AidenUi.MinimumTouchTarget)
                ) {
                    Text(
                        text = stringResource(R.string.chat_visual_prompt_dismiss),
                        color = palette.secondary
                    )
                }
                AidenPrimaryButton(
                    text = stringResource(R.string.chat_visual_prompt_add),
                    onClick = onAdd
                )
            }
        }
    }
}

@Composable
private fun AidenVisualViewerMessage(
    text: String,
    onRetry: () -> Unit,
    onViewImage: (() -> Unit)? = null
) {
    val palette = AidenTheme.palette
    Column(
        modifier = Modifier.fillMaxSize().padding(horizontal = 24.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp, Alignment.CenterVertically),
        horizontalAlignment = Alignment.CenterHorizontally
    ) {
        Icon(
            imageVector = Icons.Default.Warning,
            contentDescription = null,
            tint = palette.warning,
            modifier = Modifier.size(28.dp)
        )
        Text(
            text = text,
            style = MaterialTheme.typography.bodyMedium,
            color = palette.foreground,
            textAlign = TextAlign.Center,
            modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite }
        )
        AidenTonalButton(text = stringResource(R.string.action_retry), onClick = onRetry)
        if (onViewImage != null) {
            TextButton(
                onClick = onViewImage,
                modifier = Modifier.heightIn(min = AidenUi.MinimumTouchTarget)
            ) {
                Text(
                    text = stringResource(R.string.chat_visual_viewer_view_image),
                    color = palette.accentText
                )
            }
        }
    }
}

/**
 * The viewer page in a locked-down [WebView]. It hears the page only through a
 * main-frame `AidenVisualBridge` listener, so the sandboxed guest frame can't
 * post on it. [inline] is a chat row's live visual: the row sizes it from the
 * page's reported height, so it neither scrolls nor keeps a drag from the
 * chat, and it takes prompts and links only right after a touch on it
 * ([AidenVisualMessageRelay]). A WebView too old for the listener counts as gone.
 */
@Composable
internal fun AidenVisualWebView(
    html: String,
    onMessage: (AidenVisualBridgeMessage) -> Unit,
    onRendererGone: () -> Unit,
    modifier: Modifier = Modifier,
    inline: Boolean = false
) {
    val currentOnMessage by rememberUpdatedState(onMessage)
    val currentOnRendererGone by rememberUpdatedState(onRendererGone)
    val relay = remember {
        AidenVisualMessageRelay(
            inline = inline,
            clock = SystemClock::uptimeMillis,
            frames = AidenChoreographerFrames()
        ) { message -> currentOnMessage(message) }
    }
    DisposableEffect(relay) {
        onDispose { relay.close() }
    }
    AndroidView(
        factory = { context ->
            createAidenVisualWebView(context, inline, relay) { currentOnRendererGone() }.also { webView ->
                if (aidenVisualViewerSupported() && WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER)) {
                    if (inline && WebViewFeature.isFeatureSupported(WebViewFeature.DOCUMENT_START_SCRIPT)) {
                        WebViewCompat.addDocumentStartJavaScript(webView, INLINE_LAYOUT_SCRIPT, setOf("*"))
                    }
                    WebViewCompat.addWebMessageListener(
                        webView,
                        AIDEN_VISUAL_BRIDGE_NAME,
                        // The page has an opaque origin; the listener itself drops subframes.
                        setOf("*")
                    ) { _, message, _, isMainFrame, _ ->
                        if (!isMainFrame) return@addWebMessageListener
                        val parsed = message.data?.let(AidenVisualBridgeMessage::parse) ?: return@addWebMessageListener
                        relay.receive(parsed)
                    }
                    // No base URL: the page gets an opaque origin and nothing to resolve against.
                    webView.loadDataWithBaseURL(null, html, "text/html", "utf-8", null)
                } else {
                    webView.post { currentOnRendererGone() }
                }
            }
        },
        modifier = modifier,
        onRelease = { webView ->
            relay.close()
            webView.stopLoading()
            if (WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER)) {
                WebViewCompat.removeWebMessageListener(webView, AIDEN_VISUAL_BRIDGE_NAME)
            }
            webView.webChromeClient = null
            webView.destroy()
        }
    )
}

/** Whether this device's WebView can carry the viewer's main-frame channel. */
internal fun aidenVisualViewerSupported(): Boolean =
    runCatching { WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER) }.getOrDefault(false)

/**
 * Inline, the viewer's root never scrolls: a visual taller than the row is
 * cut off (the expand button shows all of it), and a drag on it moves the chat.
 */
private const val INLINE_LAYOUT_SCRIPT = """
if (window.top === window) {
  const style = document.createElement("style");
  style.textContent = "#root { overflow: hidden !important; overscroll-behavior: auto !important; }";
  document.documentElement.appendChild(style);
}
"""

@SuppressLint("SetJavaScriptEnabled")
private fun createAidenVisualWebView(
    context: Context,
    inline: Boolean,
    relay: AidenVisualMessageRelay,
    onRendererGone: () -> Unit
): WebView = (if (inline) AidenInlineWebView(context, relay::touched) else WebView(context)).apply {
    settings.apply {
        javaScriptEnabled = true
        allowFileAccess = false
        allowContentAccess = false
        setSupportMultipleWindows(false)
        javaScriptCanOpenWindowsAutomatically = false
        mediaPlaybackRequiresUserGesture = true
        domStorageEnabled = false
        setGeolocationEnabled(false)
        cacheMode = WebSettings.LOAD_NO_CACHE
    }
    // The page paints its own themed background; transparency avoids a white flash in dark mode.
    setBackgroundColor(android.graphics.Color.TRANSPARENT)
    webViewClient = AidenVisualWebViewClient(onRendererGone)
    webChromeClient = AidenVisualWebChromeClient()
    if (inline) {
        isVerticalScrollBarEnabled = false
        isHorizontalScrollBarEnabled = false
        overScrollMode = android.view.View.OVER_SCROLL_NEVER
    }
}

/**
 * A chat row's web view. It never scrolls itself, notes each act of the
 * person's for [AidenVisualMessageRelay] (a touch, a TalkBack or Switch Access
 * click on the page, or Enter or Space from a keyboard), and never keeps the
 * chat from taking a drag: the page may ask its parents not to intercept
 * (Chromium does while it handles a gesture), and this withdraws the request
 * after every event, so a vertical drag that starts on a visual still scrolls
 * the transcript.
 */
@SuppressLint("ViewConstructor")
private class AidenInlineWebView(
    context: Context,
    private val onActivation: () -> Unit
) : WebView(context) {
    override fun dispatchTouchEvent(event: MotionEvent): Boolean {
        onActivation()
        val handled = super.dispatchTouchEvent(event)
        parent?.requestDisallowInterceptTouchEvent(false)
        return handled
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        if (event.keyCode in ACTIVATION_KEYS) onActivation()
        return super.dispatchKeyEvent(event)
    }

    override fun getAccessibilityNodeProvider(): AccessibilityNodeProvider? {
        val provider = super.getAccessibilityNodeProvider() ?: return null
        return AidenActivationNodeProvider(provider, onActivation)
    }

    override fun overScrollBy(
        deltaX: Int,
        deltaY: Int,
        scrollX: Int,
        scrollY: Int,
        scrollRangeX: Int,
        scrollRangeY: Int,
        maxOverScrollX: Int,
        maxOverScrollY: Int,
        isTouchEvent: Boolean
    ): Boolean = false

    override fun scrollTo(x: Int, y: Int) {
        super.scrollTo(0, 0)
    }

    private companion object {
        val ACTIVATION_KEYS = setOf(
            KeyEvent.KEYCODE_ENTER,
            KeyEvent.KEYCODE_NUMPAD_ENTER,
            KeyEvent.KEYCODE_SPACE,
            KeyEvent.KEYCODE_DPAD_CENTER
        )
    }
}

/** The page's accessibility nodes, unchanged, noting each click a service performs on one. */
private class AidenActivationNodeProvider(
    private val provider: AccessibilityNodeProvider,
    private val onActivation: () -> Unit
) : AccessibilityNodeProvider() {
    override fun createAccessibilityNodeInfo(virtualViewId: Int): AccessibilityNodeInfo? =
        provider.createAccessibilityNodeInfo(virtualViewId)

    override fun findAccessibilityNodeInfosByText(text: String?, virtualViewId: Int): MutableList<AccessibilityNodeInfo>? =
        provider.findAccessibilityNodeInfosByText(text, virtualViewId)

    override fun findFocus(focus: Int): AccessibilityNodeInfo? = provider.findFocus(focus)

    override fun addExtraDataToAccessibilityNodeInfo(
        virtualViewId: Int,
        info: AccessibilityNodeInfo?,
        extraDataKey: String?,
        arguments: Bundle?
    ) {
        provider.addExtraDataToAccessibilityNodeInfo(virtualViewId, info, extraDataKey, arguments)
    }

    override fun performAction(virtualViewId: Int, action: Int, arguments: Bundle?): Boolean {
        if (action == AccessibilityNodeInfo.ACTION_CLICK || action == AccessibilityNodeInfo.ACTION_LONG_CLICK) {
            onActivation()
        }
        return provider.performAction(virtualViewId, action, arguments)
    }
}

/** Runs a callback on the next frame; at most one waits at a time. */
internal interface AidenFrameScheduler {
    fun post(callback: () -> Unit)
    fun cancel()
}

private class AidenChoreographerFrames : AidenFrameScheduler {
    private var pending: Choreographer.FrameCallback? = null

    override fun post(callback: () -> Unit) {
        cancel()
        val frame = Choreographer.FrameCallback {
            pending = null
            callback()
        }
        pending = frame
        Choreographer.getInstance().postFrameCallback(frame)
    }

    override fun cancel() {
        pending?.let { Choreographer.getInstance().removeFrameCallback(it) }
        pending = null
    }
}

/**
 * Hands the page's messages on, on the main thread. Heights wait for the next
 * frame, so a burst becomes one, and heights that move less than a point are
 * dropped; anything else first hands on the waiting height, so `ready` always
 * follows it. Inline, prompts and links count only within a second of a touch
 * on the web view ([AidenInlineVisualGate]), so a page can't raise a dialog
 * just because its row scrolled into view. Nothing is delivered once closed.
 */
internal class AidenVisualMessageRelay(
    private val inline: Boolean,
    private val clock: () -> Long,
    private val frames: AidenFrameScheduler,
    private val onMessage: (AidenVisualBridgeMessage) -> Unit
) {
    private val gate = AidenInlineVisualGate()
    private var pendingHeight: Float? = null
    private var open = true

    fun touched() {
        gate.touched(clock())
    }

    fun receive(message: AidenVisualBridgeMessage) {
        if (!open) return
        when (message) {
            is AidenVisualBridgeMessage.Resize -> {
                val waiting = pendingHeight != null
                pendingHeight = message.height
                if (!waiting) frames.post { flushHeight() }
            }
            is AidenVisualBridgeMessage.Prompt, is AidenVisualBridgeMessage.OpenUrl -> {
                if (inline && !gate.admitsAction(clock())) return
                flushHeight()
                onMessage(message)
            }
            AidenVisualBridgeMessage.Ready -> {
                flushHeight()
                onMessage(message)
            }
        }
    }

    fun close() {
        open = false
        pendingHeight = null
        frames.cancel()
    }

    private fun flushHeight() {
        val height = pendingHeight ?: return
        pendingHeight = null
        frames.cancel()
        if (!open) return
        gate.height(height)?.let { onMessage(AidenVisualBridgeMessage.Resize(it)) }
    }
}

/** Denies every navigation after the initial document and every subresource fetch. */
private class AidenVisualWebViewClient(
    private val onRendererGone: () -> Unit
) : WebViewClient() {
    override fun shouldOverrideUrlLoading(view: WebView?, request: WebResourceRequest?): Boolean = true

    override fun shouldInterceptRequest(view: WebView?, request: WebResourceRequest?): WebResourceResponse? {
        val scheme = request?.url?.scheme?.lowercase() ?: return null
        if (scheme !in BLOCKED_SCHEMES) return null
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
        // The view is unusable now; the screen replaces it, which destroys this one.
        onRendererGone()
        return true
    }

    private companion object {
        val BLOCKED_SCHEMES = setOf("http", "https", "file", "content")
    }
}

/** Denies permissions, windows, file pickers and JavaScript dialogs. */
private class AidenVisualWebChromeClient : WebChromeClient() {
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

internal fun openAidenVisualLink(context: Context, url: String) {
    // Checked again here: only a confirmed https link without user info leaves the app.
    if (!AidenVisualBridgeMessage.isOpenableUrl(url)) return
    try {
        context.startActivity(
            Intent(Intent.ACTION_VIEW, url.toUri()).addCategory(Intent.CATEGORY_BROWSABLE)
        )
    } catch (_: Exception) {
        // No browser; the link stays unopened.
    }
}
