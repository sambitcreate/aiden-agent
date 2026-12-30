package sbtbiswas.AidenOnTheGo.features.workspaces

import android.content.Context
import android.content.Intent
import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Clear
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Share
import androidx.compose.material.icons.automirrored.outlined.Article
import androidx.compose.material.icons.outlined.WifiOff
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextField
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.net.toUri
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import java.time.Instant
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.remote.AidenConnectionState
import sbtbiswas.AidenOnTheGo.features.remote.AidenHtmlPreviewTheme
import sbtbiswas.AidenOnTheGo.features.remote.AidenPreviewNavigation
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.features.remote.AidenSandboxedHtmlView
import sbtbiswas.AidenOnTheGo.features.remote.pairing
import sbtbiswas.AidenOnTheGo.navigation.LocalAidenShowsUpNavigation
import sbtbiswas.AidenOnTheGo.models.AidenInboxDuration
import sbtbiswas.AidenOnTheGo.models.AidenVisualDocumentRequest
import sbtbiswas.AidenOnTheGo.models.AidenVisualDocumentScheme
import sbtbiswas.AidenOnTheGo.models.AidenWorkspaceArtifactList
import sbtbiswas.AidenOnTheGo.models.AidenWorkspaceArtifactSummary
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogConfirmButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogDismissButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenEmptyState
import sbtbiswas.AidenOnTheGo.ui.theme.AidenGroupCard
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenPrimaryButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSegmentedPillRow
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonBlock
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonList
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTonalButton
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReadableWidth
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.aidenTextFieldColors

private enum class AidenArtifactViewMode { PREVIEW, SOURCE }

/**
 * The page a workspace's Artifacts tile opens: the pages Aiden saved in the
 * workspace, newest first. A row opens its page as a read-only snapshot in the
 * sandboxed viewer, drawn for the phone's light or dark look and theme.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenWorkspaceArtifactsScreen(
    workspaceId: String,
    coordinator: AidenRemoteCoordinator,
    onNavigateBack: () -> Unit,
    workspaceName: String? = null
) {
    val activeInstallationId by coordinator.installationStore.activeInstallationId.collectAsStateWithLifecycle()
    val connectionState by coordinator.connectionState.collectAsStateWithLifecycle()
    val client by coordinator.client.collectAsStateWithLifecycle()
    val serverInfo by coordinator.serverInfo.collectAsStateWithLifecycle()
    val installations by coordinator.installationStore.installations.collectAsStateWithLifecycle()
    val activeInstallation = installations.firstOrNull { it.id == activeInstallationId }
    val host = serverInfo?.host
    val isOnline = connectionState == AidenConnectionState.CONNECTED && client != null
    val canReadWorkspaces =
        activeInstallation?.hasNegotiatedAccess(AidenRemoteCapability.WORKSPACE_READ) == true
    val route = remember(host, isOnline, canReadWorkspaces) {
        AidenWorkspaceArtifactsViewModel.route(host, isOnline, canReadWorkspaces)
    }
    val routeKey = when (route) {
        AidenWorkspaceArtifactsRoute.Ask -> "ask"
        AidenWorkspaceArtifactsRoute.Offline -> "offline"
        is AidenWorkspaceArtifactsRoute.Unavailable -> "unavailable:${route.reason}"
    }
    val pairing = activeInstallation?.pairing
    val viewModel = remember(workspaceId, pairing) {
        AidenWorkspaceArtifactsViewModel(workspaceId)
    }
    val transport = remember(route, client) {
        val activeClient = client
        if (route == AidenWorkspaceArtifactsRoute.Ask && activeClient != null) {
            AidenRemoteClientWorkspaceArtifacts(activeClient)
        } else {
            null
        }
    }
    val state by viewModel.state.collectAsStateWithLifecycle()
    val scope = rememberCoroutineScope()
    var isRefreshing by remember { mutableStateOf(false) }
    var searchQuery by remember(workspaceId, pairing) { mutableStateOf("") }
    var opened by remember(workspaceId, pairing) {
        mutableStateOf<AidenWorkspaceArtifactSummary?>(null)
    }
    var lastOpened by remember(workspaceId, pairing) {
        mutableStateOf<AidenWorkspaceArtifactSummary?>(null)
    }
    val listState = rememberLazyListState()

    LaunchedEffect(viewModel, routeKey, client) {
        viewModel.load(route, transport)
    }

    fun refresh() {
        if (isRefreshing) return
        isRefreshing = true
        scope.launch {
            try {
                viewModel.load(route, transport)
            } finally {
                isRefreshing = false
            }
        }
    }

    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val showsUp = LocalAidenShowsUpNavigation.current
    val now = rememberArtifactNow()
    val filtered = remember(state.artifacts, searchQuery) {
        val query = searchQuery.trim()
        if (query.isEmpty()) {
            state.artifacts
        } else {
            state.artifacts.filter { artifact ->
                artifact.title.contains(query, ignoreCase = true) ||
                    artifact.kind.contains(query, ignoreCase = true)
            }
        }
    }

    Box(modifier = Modifier.fillMaxSize()) {
        Scaffold(
            topBar = {
                TopAppBar(
                    title = {
                        Column {
                            Text(
                                text = stringResource(R.string.artifacts_title),
                                fontWeight = FontWeight.Bold,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.semantics { heading() }
                            )
                            if (workspaceName != null) {
                                Text(
                                    text = workspaceName,
                                    style = MaterialTheme.typography.labelSmall,
                                    color = palette.secondary,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis
                                )
                            }
                        }
                    },
                    navigationIcon = {
                        if (showsUp) {
                            IconButton(onClick = onNavigateBack) {
                                Icon(
                                    Icons.AutoMirrored.Filled.ArrowBack,
                                    contentDescription = stringResource(R.string.action_back),
                                    tint = palette.foreground
                                )
                            }
                        }
                    },
                    actions = {
                        IconButton(onClick = { refresh() }, enabled = !isRefreshing) {
                            Icon(
                                Icons.Default.Refresh,
                                contentDescription = stringResource(R.string.artifacts_reload),
                                tint = palette.foreground
                            )
                        }
                    },
                    colors = TopAppBarDefaults.topAppBarColors(
                        containerColor = palette.canvas,
                        titleContentColor = palette.foreground
                    )
                )
            },
            containerColor = palette.canvas
        ) { padding ->
            PullToRefreshBox(
                isRefreshing = isRefreshing,
                onRefresh = { refresh() },
                modifier = Modifier
                    .fillMaxSize()
                    .padding(padding)
            ) {
                LazyColumn(
                    state = listState,
                    modifier = Modifier
                        .fillMaxSize()
                        .aidenReadableWidth(),
                    contentPadding = PaddingValues(horizontal = 16.dp, vertical = 8.dp),
                    verticalArrangement = Arrangement.spacedBy(AidenShape.GroupGap)
                ) {
                    val phase = state.phase
                    when (phase) {
                        AidenWorkspaceArtifactsPhase.Loading -> item(key = "artifacts-skeleton") {
                            AidenSkeletonList(
                                count = 3,
                                supporting = false,
                                loadingDescription = stringResource(R.string.artifacts_loading)
                            )
                        }
                        is AidenWorkspaceArtifactsPhase.Unavailable -> item(key = "artifacts-unavailable") {
                            AidenEmptyState(
                                icon = Icons.AutoMirrored.Outlined.Article,
                                title = stringResource(R.string.artifacts_unavailable_title),
                                body = phase.reason
                            )
                        }
                        is AidenWorkspaceArtifactsPhase.Failed -> item(key = "artifacts-failed") {
                            AidenEmptyState(
                                icon = Icons.Outlined.WifiOff,
                                title = stringResource(R.string.artifacts_failed_title),
                                body = phase.reason,
                                action = {
                                    AidenPrimaryButton(
                                        text = stringResource(R.string.action_try_again),
                                        onClick = { refresh() }
                                    )
                                }
                            )
                        }
                        AidenWorkspaceArtifactsPhase.Loaded -> {
                            if (state.artifacts.isNotEmpty()) {
                                item(key = "artifacts-search") {
                                    ArtifactSearchField(
                                        query = searchQuery,
                                        onQueryChange = { searchQuery = it }
                                    )
                                }
                            }
                            if (state.artifacts.isEmpty()) {
                                item(key = "artifacts-empty") {
                                    AidenEmptyState(
                                        icon = Icons.AutoMirrored.Outlined.Article,
                                        title = stringResource(R.string.artifacts_no_pages_title),
                                        body = stringResource(R.string.artifacts_no_pages_body)
                                    )
                                }
                            } else if (filtered.isEmpty()) {
                                item(key = "artifacts-no-matches") {
                                    AidenEmptyState(
                                        icon = Icons.Default.Search,
                                        title = stringResource(R.string.artifacts_no_matches_title),
                                        body = stringResource(R.string.artifacts_no_matches_body)
                                    )
                                }
                            } else {
                                itemsIndexed(filtered, key = { _, artifact -> artifact.id }) { index, artifact ->
                                    AidenWorkspaceArtifactRow(
                                        artifact = artifact,
                                        index = index,
                                        count = filtered.size,
                                        now = now,
                                        onClick = {
                                            lastOpened = artifact
                                            opened = artifact
                                        }
                                    )
                                }
                            }
                            val refreshFailure = state.refreshFailure
                            if (refreshFailure != null) {
                                item(key = "artifacts-refresh-failure") {
                                    AidenWorkspaceInlineRefreshError(
                                        message = refreshFailure,
                                        onRetry = { refresh() }
                                    )
                                }
                            }
                            if (state.truncated) {
                                item(key = "artifacts-truncated") {
                                    Text(
                                        text = pluralStringResource(
                                            R.plurals.artifacts_truncated,
                                            AidenWorkspaceArtifactList.MAX_ARTIFACTS,
                                            AidenWorkspaceArtifactList.MAX_ARTIFACTS
                                        ),
                                        style = MaterialTheme.typography.bodySmall,
                                        color = palette.secondary,
                                        modifier = Modifier.padding(horizontal = 4.dp)
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }

        AnimatedVisibility(
            visible = opened != null,
            enter = fadeIn(AidenMotion.nonSpatial(reduceMotion)),
            exit = fadeOut(AidenMotion.nonSpatial(reduceMotion)),
            modifier = Modifier.fillMaxSize()
        ) {
            val viewerArtifact = opened ?: lastOpened
            if (viewerArtifact != null) {
                AidenWorkspaceArtifactViewer(
                    artifact = viewerArtifact,
                    viewModel = viewModel,
                    transport = transport,
                    onDismiss = { opened = null }
                )
            }
        }
    }
}

@Composable
private fun rememberArtifactNow(): Instant {
    var now by remember { mutableStateOf(Instant.now()) }
    LaunchedEffect(Unit) {
        while (true) {
            delay(30_000)
            now = Instant.now()
        }
    }
    return now
}

@Composable
private fun ArtifactSearchField(query: String, onQueryChange: (String) -> Unit) {
    val palette = AidenTheme.palette
    TextField(
        value = query,
        onValueChange = onQueryChange,
        placeholder = { Text(stringResource(R.string.artifacts_search_placeholder)) },
        leadingIcon = {
            Icon(
                Icons.Default.Search,
                contentDescription = stringResource(R.string.action_search),
                tint = palette.secondary
            )
        },
        trailingIcon = {
            if (query.isNotEmpty()) {
                IconButton(onClick = { onQueryChange("") }) {
                    Icon(
                        Icons.Default.Clear,
                        contentDescription = stringResource(R.string.artifacts_search_clear),
                        tint = palette.secondary
                    )
                }
            }
        },
        modifier = Modifier.fillMaxWidth(),
        colors = aidenTextFieldColors(),
        singleLine = true
    )
}

@Composable
private fun AidenWorkspaceArtifactRow(
    artifact: AidenWorkspaceArtifactSummary,
    index: Int,
    count: Int,
    now: Instant,
    onClick: () -> Unit
) {
    val palette = AidenTheme.palette
    val age = AidenInboxDuration.text(artifact.updatedAt, now)
    val updatedDescription = stringResource(R.string.artifacts_updated_cd, age)
    AidenGroupCard(
        index = index,
        count = count,
        onClick = onClick,
        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 12.dp),
        modifier = Modifier.semantics {
            contentDescription = "${artifact.title}. $updatedDescription"
        }
    ) {
        Icon(
            Icons.AutoMirrored.Outlined.Article,
            contentDescription = null,
            tint = palette.accent,
            modifier = Modifier.size(22.dp)
        )
        Text(
            text = artifact.title,
            style = MaterialTheme.typography.titleMedium,
            fontWeight = FontWeight.SemiBold,
            color = palette.foreground,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f)
        )
        Text(
            text = age,
            style = MaterialTheme.typography.labelMedium,
            color = palette.secondary,
            maxLines = 1
        )
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun AidenWorkspaceArtifactViewer(
    artifact: AidenWorkspaceArtifactSummary,
    viewModel: AidenWorkspaceArtifactsViewModel,
    transport: AidenWorkspaceArtifactsTransport?,
    onDismiss: () -> Unit
) {
    val palette = AidenTheme.palette
    val appearance = AidenTheme.config
    val context = LocalContext.current
    val scheme = AidenVisualDocumentScheme.forDarkTheme(palette.isDark)
    val themeId = AidenVisualDocumentRequest.themeId(appearance.preset)
    val bodySize = 16f * appearance.fontSize.scaleFactor
    val themeCss = remember(palette, scheme, bodySize) {
        AidenHtmlPreviewTheme.css(
            palette = palette,
            scheme = scheme,
            bodySize = bodySize
        )
    }
    var mode by remember(artifact.id) { mutableStateOf(AidenArtifactViewMode.PREVIEW) }
    var documentLoad by remember(artifact.id) {
        mutableStateOf<AidenWorkspaceArtifactDocumentLoad?>(null)
    }
    var attempt by remember(artifact.id) { mutableIntStateOf(0) }
    var webFailed by remember(artifact.id, attempt) { mutableStateOf(false) }
    var pendingLink by remember { mutableStateOf<String?>(null) }
    val schemeWire = scheme.wire

    LaunchedEffect(artifact.id, schemeWire, themeId, attempt, transport) {
        documentLoad = null
        webFailed = false
        documentLoad = viewModel.document(artifact, scheme, themeId, transport)
    }

    BackHandler(onBack = onDismiss)

    val htmlText = when (val load = documentLoad) {
        is AidenWorkspaceArtifactDocumentLoad.Live -> load.html
        is AidenWorkspaceArtifactDocumentLoad.Cached -> load.html
        else -> null
    }
    val loadingDocumentLabel = stringResource(R.string.artifacts_loading_document)
    val previewLabel = stringResource(R.string.artifacts_view_preview)
    val sourceLabel = stringResource(R.string.artifacts_view_source)

    Scaffold(
        topBar = {
            TopAppBar(
                title = {
                    Text(
                        text = artifact.title,
                        fontWeight = FontWeight.Bold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.semantics { heading() }
                    )
                },
                navigationIcon = {
                    IconButton(onClick = onDismiss) {
                        Icon(
                            Icons.AutoMirrored.Filled.ArrowBack,
                            contentDescription = stringResource(R.string.action_back),
                            tint = palette.foreground
                        )
                    }
                },
                actions = {
                    IconButton(
                        onClick = {
                            val html = htmlText ?: return@IconButton
                            shareArtifactHtml(context, artifact.title, html)
                        },
                        enabled = htmlText != null
                    ) {
                        Icon(
                            Icons.Default.Share,
                            contentDescription = stringResource(R.string.artifacts_share),
                            tint = palette.foreground
                        )
                    }
                    IconButton(onClick = { attempt += 1 }) {
                        Icon(
                            Icons.Default.Refresh,
                            contentDescription = stringResource(R.string.artifacts_reload),
                            tint = palette.foreground
                        )
                    }
                },
                colors = TopAppBarDefaults.topAppBarColors(
                    containerColor = palette.canvas,
                    titleContentColor = palette.foreground
                )
            )
        },
        containerColor = palette.canvas
    ) { padding ->
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
        ) {
            AidenSegmentedPillRow(
                options = listOf(AidenArtifactViewMode.PREVIEW, AidenArtifactViewMode.SOURCE),
                selected = mode,
                onSelect = { mode = it },
                label = { option ->
                    if (option == AidenArtifactViewMode.PREVIEW) previewLabel else sourceLabel
                },
                modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp)
            )
            val load = documentLoad
            when {
                load == null -> Column(
                    modifier = Modifier
                        .fillMaxSize()
                        .padding(16.dp)
                        .clearAndSetSemantics { contentDescription = loadingDocumentLabel },
                    verticalArrangement = Arrangement.spacedBy(10.dp)
                ) {
                    AidenSkeletonBlock(width = 180.dp, height = 14.dp)
                    AidenSkeletonBlock(height = 120.dp, shape = MaterialTheme.shapes.medium)
                    AidenSkeletonBlock(height = 14.dp)
                }
                load is AidenWorkspaceArtifactDocumentLoad.Failed -> AidenArtifactFailure(
                    message = load.message,
                    onRetry = { attempt += 1 }
                )
                load is AidenWorkspaceArtifactDocumentLoad.Live ||
                    load is AidenWorkspaceArtifactDocumentLoad.Cached -> {
                    val html = when (load) {
                        is AidenWorkspaceArtifactDocumentLoad.Live -> load.html
                        is AidenWorkspaceArtifactDocumentLoad.Cached -> load.html
                    }
                    if (load is AidenWorkspaceArtifactDocumentLoad.Cached) {
                        AidenArtifactOutdatedNotice(onRetry = { attempt += 1 })
                    }
                    when (mode) {
                        AidenArtifactViewMode.SOURCE -> AidenArtifactSourceView(html)
                        AidenArtifactViewMode.PREVIEW -> if (webFailed) {
                            AidenArtifactFailure(
                                message = stringResource(R.string.artifacts_could_not_display),
                                onRetry = { attempt += 1 }
                            )
                        } else {
                            val previewDescription = stringResource(R.string.artifacts_preview_cd)
                            AidenSandboxedHtmlView(
                                html = html,
                                allowsScripts = true,
                                themeCSS = themeCss,
                                modifier = Modifier
                                    .fillMaxSize()
                                    .semantics { contentDescription = previewDescription },
                                reloadKey = attempt,
                                onLinkOffer = { pendingLink = it },
                                onFailure = { webFailed = true }
                            )
                        }
                    }
                }
            }
        }
    }

    pendingLink?.let { link ->
        AlertDialog(
            onDismissRequest = { pendingLink = null },
            title = { Text(stringResource(R.string.artifacts_link_title)) },
            text = {
                Text(
                    text = link,
                    style = MaterialTheme.typography.bodyMedium,
                    color = palette.secondary,
                    maxLines = 6,
                    overflow = TextOverflow.Ellipsis
                )
            },
            confirmButton = {
                AidenDialogConfirmButton(
                    text = stringResource(R.string.artifacts_link_open),
                    onClick = {
                        pendingLink = null
                        openArtifactLink(context, link)
                    }
                )
            },
            dismissButton = {
                AidenDialogDismissButton(onClick = { pendingLink = null })
            },
            shape = AidenShape.Dialog,
            containerColor = palette.raised
        )
    }
}

@Composable
private fun AidenArtifactSourceView(html: String) {
    val palette = AidenTheme.palette
    val vertical = rememberScrollState()
    val horizontal = rememberScrollState()
    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(palette.canvas)
    ) {
        SelectionContainer(
            modifier = Modifier
                .fillMaxSize()
                .verticalScroll(vertical)
                .horizontalScroll(horizontal)
                .padding(16.dp)
        ) {
            Text(
                text = html,
                style = MaterialTheme.typography.bodyMedium.copy(
                    fontFamily = FontFamily.Monospace,
                    fontSize = 13.sp,
                    lineHeight = 20.sp
                ),
                color = palette.foreground
            )
        }
    }
}

@Composable
private fun AidenArtifactOutdatedNotice(onRetry: () -> Unit) {
    val palette = AidenTheme.palette
    Surface(
        color = palette.raised,
        contentColor = palette.foreground,
        modifier = Modifier.fillMaxWidth()
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.padding(start = 16.dp, end = 8.dp, top = 4.dp, bottom = 4.dp)
        ) {
            Text(
                text = stringResource(R.string.artifacts_outdated),
                style = MaterialTheme.typography.bodySmall,
                color = palette.secondary,
                modifier = Modifier.weight(1f)
            )
            AidenTonalButton(
                text = stringResource(R.string.action_retry),
                onClick = onRetry,
                contentPadding = PaddingValues(horizontal = 12.dp, vertical = 4.dp)
            )
        }
    }
}

@Composable
private fun AidenArtifactFailure(message: String, onRetry: () -> Unit) {
    val palette = AidenTheme.palette
    Column(
        modifier = Modifier
            .fillMaxSize()
            .padding(24.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp, Alignment.CenterVertically),
        horizontalAlignment = Alignment.CenterHorizontally
    ) {
        Icon(
            Icons.Outlined.WifiOff,
            contentDescription = null,
            tint = palette.warning,
            modifier = Modifier.size(32.dp)
        )
        Text(
            text = message,
            style = MaterialTheme.typography.bodyMedium,
            color = palette.foreground,
            textAlign = TextAlign.Center
        )
        AidenPrimaryButton(
            text = stringResource(R.string.action_retry),
            onClick = onRetry
        )
    }
}

private fun shareArtifactHtml(context: Context, title: String, html: String) {
    val send = Intent(Intent.ACTION_SEND).apply {
        type = "text/html"
        putExtra(Intent.EXTRA_SUBJECT, title)
        putExtra(Intent.EXTRA_TEXT, html)
    }
    val chooser = Intent.createChooser(send, context.getString(R.string.artifacts_share_chooser))
    try {
        context.startActivity(chooser)
    } catch (_: Exception) {
        // No share target is available; the page stays open.
    }
}

private fun openArtifactLink(context: Context, rawUrl: String) {
    val url = AidenPreviewNavigation.externalUrl(rawUrl) ?: return
    try {
        context.startActivity(
            Intent(Intent.ACTION_VIEW, url.toUri()).addCategory(Intent.CATEGORY_BROWSABLE)
        )
    } catch (_: Exception) {
        // No browser handles the link; it stays unopened.
    }
}
