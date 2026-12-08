package sbtbiswas.AidenOnTheGo.features.chat

import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.OpenInFull
import androidx.compose.material3.FilledTonalIconButton
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.onVisibilityChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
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
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonBlock
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion

/**
 * Heights for a visual drawn live in its chat row, in dp. They match the
 * desktop's inline frame (`MIN_INLINE_VISUAL_HEIGHT`…`MAX_INLINE_VISUAL_HEIGHT`).
 */
object AidenInlineVisualHeight {
    const val MINIMUM = 64f
    const val MAXIMUM = 1_600f
    /** The skeleton's height for a visual with no snapshot to size it. */
    const val PLACEHOLDER = 180f

    fun clamp(height: Float): Float? {
        if (!height.isFinite() || height <= 0f) return null
        return kotlin.math.ceil(height).coerceIn(MINIMUM, MAXIMUM)
    }
}

/**
 * One chat row's live visual, from asking for its page to drawing it. The row
 * shows the snapshot (or a skeleton) until the page has drawn and said how
 * tall it is, then crossfades to the page. Immutable: each step returns the
 * next state.
 */
data class AidenInlineVisualState(
    val phase: Phase = Phase.IDLE,
    /** The page's last reported height, clamped; kept after the page is let go. */
    val height: Float? = null,
    val hasBeenLive: Boolean = false,
    /** The page said `ready` without a height: an older Mac, whose pages can't be sized inline. */
    val reportsNoHeight: Boolean = false,
    private val reportedThisPage: Boolean = false
) {
    enum class Phase {
        /** No page: the row shows its snapshot or skeleton. */
        IDLE,
        /** Waiting for the page from the Mac. */
        LOADING,
        /** The page is drawing in a hidden web view. */
        RENDERING,
        /** The page has drawn and reported its height; the row shows it. */
        LIVE,
        /**
         * This row stays on its snapshot or text: the page did not load, stopped
         * responding, or came from a Mac whose page reports no height.
         */
        UNAVAILABLE
    }

    val isLive: Boolean get() = phase == Phase.LIVE
    val isAvailable: Boolean get() = phase != Phase.UNAVAILABLE

    fun loading(): AidenInlineVisualState = if (phase == Phase.IDLE) copy(phase = Phase.LOADING) else this

    fun documentLoaded(): AidenInlineVisualState =
        if (phase == Phase.LOADING) copy(phase = Phase.RENDERING, reportedThisPage = false) else this

    fun failed(): AidenInlineVisualState = copy(phase = Phase.UNAVAILABLE)

    /** The page is let go (its slot went to another row, or the row left the list). */
    fun released(): AidenInlineVisualState = if (phase == Phase.UNAVAILABLE) this else copy(phase = Phase.IDLE)

    fun receive(message: AidenVisualBridgeMessage): AidenInlineVisualState = when (message) {
        is AidenVisualBridgeMessage.Resize -> {
            val clamped = AidenInlineVisualHeight.clamp(message.height)
            if ((phase == Phase.RENDERING || phase == Phase.LIVE) && clamped != null) {
                copy(height = clamped, reportedThisPage = true)
            } else this
        }
        // `ready` with no height first: an older Mac's page, which can't be sized inline.
        AidenVisualBridgeMessage.Ready -> when {
            phase != Phase.RENDERING -> this
            reportedThisPage -> settled()
            else -> copy(phase = Phase.UNAVAILABLE, reportsNoHeight = true)
        }
        is AidenVisualBridgeMessage.Prompt, is AidenVisualBridgeMessage.OpenUrl -> this
    }

    /** A page that never says ready is shown if it reported a height, and given up otherwise. */
    fun renderTimedOut(): AidenInlineVisualState = if (phase == Phase.RENDERING) settled() else this

    private fun settled(): AidenInlineVisualState =
        if (reportedThisPage) copy(phase = Phase.LIVE, hasBeenLive = true) else copy(phase = Phase.UNAVAILABLE)

    companion object {
        /** A row on a Mac known to send pages without a height: no fetch, no live view. */
        val HOST_WITHOUT_HEIGHT = AidenInlineVisualState(phase = Phase.UNAVAILABLE, reportsNoHeight = true)
    }
}

/**
 * What an inline row lets through from its page. Prompts and links count only
 * within a second of a real touch on that web view, so a page cannot raise a
 * dialog just because its row scrolled into view. Heights that move less than
 * a point are dropped. Times are milliseconds on one monotonic clock.
 */
class AidenInlineVisualGate {
    private var lastTouch: Long? = null
    private var deliveredHeight: Float? = null

    fun touched(nowMillis: Long) {
        lastTouch = nowMillis
    }

    fun admitsAction(nowMillis: Long): Boolean {
        val touch = lastTouch ?: return false
        return nowMillis >= touch && nowMillis - touch <= TOUCH_WINDOW_MILLIS
    }

    /** The height to hand on, or null when it barely differs from the last one. */
    fun height(height: Float): Float? {
        val last = deliveredHeight
        if (last != null && kotlin.math.abs(height - last) < MINIMUM_HEIGHT_CHANGE) return null
        deliveredHeight = height
        return height
    }

    companion object {
        const val TOUCH_WINDOW_MILLIS = 1_000L
        const val MINIMUM_HEIGHT_CHANGE = 1f
    }
}

/**
 * Which rows may hold a live web view. Web views are heavy, so at most
 * [capacity] rows hold one at a time. A row asks when it scrolls into view; it
 * gets a free slot, else the slot of the least recently seen row that is off
 * screen, else it waits for a holder to leave the screen. Rows let go of their
 * slot when they leave the list. Immutable: each step returns the next budget.
 */
data class AidenLiveVisualBudget(
    val capacity: Int = DEFAULT_CAPACITY,
    /** Slot holders, least recently seen first. */
    val holders: List<String> = emptyList(),
    /** Visible rows waiting for a slot, in the order they asked. */
    val waiting: List<String> = emptyList(),
    private val visible: Set<String> = emptySet()
) {
    init {
        require(capacity >= 1)
    }

    fun holdsSlot(id: String): Boolean = id in holders

    fun visibility(id: String, isVisible: Boolean): AidenLiveVisualBudget {
        if (isVisible) {
            val nowVisible = visible + id
            return when {
                id in holders -> copy(holders = holders - id + id, visible = nowVisible)
                holders.size < capacity -> copy(holders = holders + id, visible = nowVisible)
                else -> {
                    val victim = holders.firstOrNull { it !in nowVisible }
                    if (victim != null) {
                        copy(holders = holders - victim + id, visible = nowVisible)
                    } else {
                        copy(waiting = if (id in waiting) waiting else waiting + id, visible = nowVisible)
                    }
                }
            }
        }
        val remaining = waiting - id
        val next = remaining.firstOrNull()
        // An off-screen holder keeps its page until a visible row needs the slot.
        return if (id in holders && next != null) {
            copy(holders = holders - id + next, waiting = remaining.drop(1), visible = visible - id)
        } else {
            copy(waiting = remaining, visible = visible - id)
        }
    }

    /** The row left the list or gave up on its live view. */
    fun removed(id: String): AidenLiveVisualBudget {
        val remaining = waiting - id
        if (id !in holders) return copy(waiting = remaining, visible = visible - id)
        val next = remaining.firstOrNull()
        return copy(
            holders = if (next != null) holders - id + next else holders - id,
            waiting = if (next != null) remaining.drop(1) else remaining,
            visible = visible - id
        )
    }

    companion object {
        const val DEFAULT_CAPACITY = 2
    }
}

/**
 * The Mac builds whose viewer pages report no height (older builds),
 * remembered for the app's lifetime so their rows skip the live view and its
 * download. Keyed by pairing and app version, so an updated Mac is tried
 * again; only a page fetched fresh from the Mac marks it. Main thread only.
 */
@Stable
class AidenLiveVisualHostMemory {
    private var hostsWithoutHeight by mutableStateOf(emptySet<String>())

    fun reportsNoHeight(hostIdentity: String): Boolean = hostIdentity in hostsWithoutHeight

    fun markNoHeight(hostIdentity: String) {
        if (hostIdentity !in hostsWithoutHeight) hostsWithoutHeight = hostsWithoutHeight + hostIdentity
    }

    companion object {
        val shared = AidenLiveVisualHostMemory()
    }
}

/**
 * One chat screen's live-visual slots, each row's live state, and the last
 * few pages it loaded. The list disposes rows as it scrolls, so their state
 * lives here: a row composed again keeps its last live height (no jump) and a
 * row that gave up stays on its snapshot without asking the Mac again. Main
 * thread only.
 */
@Stable
class AidenLiveVisualSlots(
    /**
     * The Mac's pairing and build, read when it matters: the app version
     * arrives with the connection, after the screen is made.
     */
    private val hostKey: () -> String,
    private val hostMemory: AidenLiveVisualHostMemory = AidenLiveVisualHostMemory.shared,
    capacity: Int = AidenLiveVisualBudget.DEFAULT_CAPACITY,
    private val maximumDocuments: Int = 3
) {
    var budget by mutableStateOf(AidenLiveVisualBudget(capacity))
        private set

    private val states = mutableStateMapOf<String, AidenInlineVisualState>()

    /** The row's live state; every row on a Mac whose pages report no height is unavailable. */
    fun state(id: String): AidenInlineVisualState =
        if (hostMemory.reportsNoHeight(hostKey())) AidenInlineVisualState.HOST_WITHOUT_HEIGHT
        else states[id] ?: AidenInlineVisualState()

    /**
     * Steps a row's state. A heightless page marks its Mac build only when
     * [fromFreshDocument]: a cached page may predate the Mac's update.
     */
    fun updateState(
        id: String,
        fromFreshDocument: Boolean = false,
        transform: (AidenInlineVisualState) -> AidenInlineVisualState
    ) {
        val next = transform(state(id))
        if (next.reportsNoHeight && fromFreshDocument) hostMemory.markNoHeight(hostKey())
        if (states[id] != next) states[id] = next
    }

    /** A page and whether it came from the Mac now, rather than the offline cache. */
    data class Document(val html: String, val isFresh: Boolean)

    private val documents = object : LinkedHashMap<String, Document>(8, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, Document>?): Boolean =
            size > maximumDocuments.coerceAtLeast(1)
    }

    fun holdsSlot(id: String): Boolean = budget.holdsSlot(id)

    fun setVisible(id: String, isVisible: Boolean) {
        budget = budget.visibility(id, isVisible)
    }

    fun remove(id: String) {
        budget = budget.removed(id)
    }

    fun document(visualId: String, scheme: String, theme: String): Document? =
        documents[documentKey(visualId, scheme, theme)]

    fun remember(document: Document, visualId: String, scheme: String, theme: String) {
        documents[documentKey(visualId, scheme, theme)] = document
    }

    private fun documentKey(visualId: String, scheme: String, theme: String) =
        "$visualId\u001f$scheme\u001f$theme"
}

/**
 * Whether live rows should stay on their snapshots to save data: the default
 * network is metered (most mobile data) or Data Saver is on. Follows the
 * default network while composed.
 */
@Composable
internal fun rememberAidenSavesData(): Boolean {
    val context = LocalContext.current.applicationContext
    val manager = remember(context) { context.getSystemService(ConnectivityManager::class.java) }
    var savesData by remember(manager) { mutableStateOf(manager?.let(::aidenSavesData) ?: false) }
    DisposableEffect(manager) {
        if (manager == null) return@DisposableEffect onDispose {}
        val callback = object : ConnectivityManager.NetworkCallback() {
            override fun onCapabilitiesChanged(network: Network, capabilities: NetworkCapabilities) {
                savesData = aidenSavesData(manager)
            }

            override fun onLost(network: Network) {
                savesData = aidenSavesData(manager)
            }
        }
        val registered = runCatching {
            manager.registerDefaultNetworkCallback(callback, Handler(Looper.getMainLooper()))
        }.isSuccess
        onDispose { if (registered) runCatching { manager.unregisterNetworkCallback(callback) } }
    }
    return savesData
}

private fun aidenSavesData(manager: ConnectivityManager): Boolean = runCatching {
    manager.isActiveNetworkMetered ||
        manager.restrictBackgroundStatus == ConnectivityManager.RESTRICT_BACKGROUND_STATUS_ENABLED
}.getOrDefault(false)

/** What a chat screen gives its rows so they can draw visuals live. */
@Stable
class AidenInlineVisualHost(
    val chatId: String,
    val hostIdentity: String,
    val cache: AidenVisualDocumentCache,
    val fetch: suspend (visualId: String, scheme: AidenVisualDocumentScheme, theme: String) -> String,
    val slots: AidenLiveVisualSlots,
    /** Appends a confirmed follow-up to the composer; null ignores prompts (read-only). */
    val onAddToMessage: ((String) -> Unit)?
)

/** Set by a chat screen whose rows may draw visuals live; null keeps rows on snapshots. */
internal val LocalAidenInlineVisualHost = compositionLocalOf<AidenInlineVisualHost?> { null }

/** How long a page may take to draw before the row gives up on it. */
private const val INLINE_RENDER_TIMEOUT_MILLIS = 15_000L

/**
 * A visual drawn live in its chat row from the Mac's viewer page. The
 * snapshot (or a skeleton) holds the row's place until the page has drawn and
 * reported its height, then crossfades to it. A row that was live keeps that
 * height on the snapshot when its page is let go, so the list never jumps.
 * The row's state lives in [AidenInlineVisualHost.slots]; once it is
 * unavailable the caller shows the snapshot or text instead.
 */
@Composable
internal fun AidenInlineLiveVisual(
    visual: AidenChatVisual,
    snapshot: AidenMessageAttachment?,
    loadAttachmentImage: suspend (AidenMessageAttachment) -> ByteArray?,
    host: AidenInlineVisualHost,
    onOpenInteractive: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val context = LocalContext.current
    val reduceMotion = aidenReduceMotion()
    val scheme = AidenVisualDocumentScheme.forDarkTheme(palette.isDark)
    val theme = AidenVisualDocumentRequest.themeId(AidenTheme.config.preset)
    val slots = host.slots
    val visualId = visual.id
    val state = slots.state(visualId)
    val holdsSlot = state.isAvailable && slots.holdsSlot(visualId)
    var document by remember(visualId) { mutableStateOf<AidenLiveVisualSlots.Document?>(null) }
    var documentGeneration by remember(visualId) { mutableIntStateOf(0) }
    var pendingPrompt by remember(visualId) { mutableStateOf<String?>(null) }
    var pendingUrl by remember(visualId) { mutableStateOf<String?>(null) }
    val throttle = remember(visualId) { AidenVisualBridgeThrottle { SystemClock.elapsedRealtime() } }
    // Callbacks and the load effect read and step the slots' state directly,
    // so they always see the newest one.
    val current: () -> AidenInlineVisualState = { slots.state(visualId) }
    val update: ((AidenInlineVisualState) -> AidenInlineVisualState) -> Unit = { step ->
        slots.updateState(visualId, transform = step)
    }
    val giveUp: () -> Unit = {
        update { it.failed() }
        document = null
        slots.remove(visualId)
    }

    DisposableEffect(visualId) {
        onDispose { slots.remove(visualId) }
    }

    LaunchedEffect(visualId, holdsSlot, scheme, theme) {
        if (!holdsSlot) {
            update { it.released() }
            document = null
            return@LaunchedEffect
        }
        // A new appearance (or a row composed again) draws the page again from the placeholder.
        update { it.released().loading() }
        document = null
        val page = slots.document(visualId, scheme.wire, theme) ?: run {
            val key = AidenVisualDocumentKey(host.hostIdentity, host.chatId, visualId, scheme.wire, theme)
            val loader = AidenVisualDocumentLoader(cache = host.cache, fetch = { host.fetch(visualId, scheme, theme) })
            val loaded = when (val result = withContext(Dispatchers.IO) { loader.load(key) }) {
                is AidenVisualDocumentLoad.Fresh -> AidenLiveVisualSlots.Document(result.html, isFresh = true)
                is AidenVisualDocumentLoad.Cached -> AidenLiveVisualSlots.Document(result.html, isFresh = false)
                is AidenVisualDocumentLoad.Failed -> null
            }
            if (loaded == null) {
                giveUp()
                return@LaunchedEffect
            }
            slots.remember(loaded, visualId, scheme.wire, theme)
            loaded
        }
        documentGeneration++
        document = page
        update { it.documentLoaded() }
        delay(INLINE_RENDER_TIMEOUT_MILLIS)
        update { it.renderTimedOut() }
        if (!current().isAvailable) giveUp()
    }

    val onBridgeMessage: (AidenVisualBridgeMessage) -> Unit = { message ->
        when (message) {
            AidenVisualBridgeMessage.Ready, is AidenVisualBridgeMessage.Resize -> {
                slots.updateState(visualId, fromFreshDocument = document?.isFresh == true) { it.receive(message) }
                if (!current().isAvailable) giveUp()
            }
            // Only ever quoted for the person to confirm; a newer one replaces it.
            // The web view lets it through only right after a touch.
            is AidenVisualBridgeMessage.Prompt -> {
                if (host.onAddToMessage != null && throttle.tryAcquire()) pendingPrompt = message.text
            }
            is AidenVisualBridgeMessage.OpenUrl -> {
                if (throttle.tryAcquire()) pendingUrl = message.url
            }
        }
    }

    // Live only while this row still holds the page; a row composed again
    // shows its placeholder (at the held height) until the page redraws.
    val live = state.isLive && holdsSlot && document != null
    val heldHeight = if (state.isLive || state.hasBeenLive) state.height else null
    val liveAlpha by animateFloatAsState(
        targetValue = if (live) 1f else 0f,
        animationSpec = AidenMotion.short(reduceMotion),
        label = "inline_visual_crossfade"
    )
    val shape = MaterialTheme.shapes.large
    val wide = visual.layout == AidenChatVisual.LAYOUT_WIDE
    val expandDescription = stringResource(R.string.chat_visual_expand_described, visual.title)
    val loadingDescription = stringResource(R.string.chat_visual_viewer_loading)
    val openInteractiveLabel = stringResource(R.string.chat_visual_open_interactive)

    AidenInlineVisualFrame(
        heldHeight = heldHeight,
        reduceMotion = reduceMotion,
        modifier = modifier
            .then(if (wide) Modifier.fillMaxWidth() else Modifier.widthIn(max = 560.dp).fillMaxWidth())
            .clip(shape)
            .onVisibilityChanged(minFractionVisible = 0.05f) { visible ->
                if (current().isAvailable) slots.setVisible(visualId, visible)
            }
    ) {
        val currentDocument = document
        if (holdsSlot && currentDocument != null) {
            key(currentDocument, documentGeneration) {
                AidenVisualWebView(
                    html = currentDocument.html,
                    onMessage = onBridgeMessage,
                    onRendererGone = giveUp,
                    inline = true,
                    modifier = Modifier
                        .matchParentSize()
                        .graphicsLayer { alpha = liveAlpha }
                )
            }
        }
        // Drawn above the page while it loads, so taps open the viewer; it has no
        // pointer input once live, so touches reach the page.
        if (!live || liveAlpha < 1f) {
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .then(if (heldHeight != null) Modifier.wrapContentHeight(Alignment.Top, unbounded = true) else Modifier)
                    .graphicsLayer { alpha = 1f - liveAlpha }
            ) {
                if (snapshot != null) {
                    AidenVisualSnapshotImage(
                        attachment = snapshot,
                        title = visual.title,
                        wide = wide,
                        loadData = loadAttachmentImage,
                        onOpenInteractive = onOpenInteractive
                    )
                } else {
                    AidenSkeletonBlock(
                        height = (state.height ?: AidenInlineVisualHeight.PLACEHOLDER).dp,
                        shape = shape,
                        modifier = Modifier
                            .semantics { contentDescription = loadingDescription }
                            .clickable(enabled = !live, onClickLabel = openInteractiveLabel, role = Role.Button, onClick = onOpenInteractive)
                    )
                }
            }
        }
        if (live) {
            FilledTonalIconButton(
                onClick = onOpenInteractive,
                colors = IconButtonDefaults.filledTonalIconButtonColors(
                    containerColor = palette.raised,
                    contentColor = palette.foreground
                ),
                modifier = Modifier
                    .align(Alignment.TopEnd)
                    .padding(6.dp)
                    .size(36.dp)
                    .graphicsLayer { alpha = liveAlpha }
                    .semantics { contentDescription = expandDescription }
            ) {
                Icon(Icons.Default.OpenInFull, contentDescription = null, modifier = Modifier.size(18.dp))
            }
        }
    }

    pendingPrompt?.let { prompt ->
        AidenVisualPromptDialog(
            prompt = prompt,
            onAdd = {
                pendingPrompt = null
                host.onAddToMessage?.invoke(prompt)
            },
            onDismiss = { pendingPrompt = null }
        )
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

/**
 * The live row's box: its content's own height until the page has a height,
 * then that height. The change animates from the height on screen (the
 * snapshot's), so the row never collapses on its way to the page's height.
 */
@Composable
internal fun AidenInlineVisualFrame(
    heldHeight: Float?,
    reduceMotion: Boolean,
    modifier: Modifier = Modifier,
    content: @Composable BoxScope.() -> Unit
) {
    Box(
        modifier = modifier
            .animateContentSize(AidenMotion.spatial(reduceMotion))
            .then(if (heldHeight != null) Modifier.height(heldHeight.dp) else Modifier),
        content = content
    )
}
