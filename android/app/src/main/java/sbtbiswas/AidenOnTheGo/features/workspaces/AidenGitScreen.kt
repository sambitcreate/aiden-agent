package sbtbiswas.AidenOnTheGo.features.workspaces

import androidx.activity.compose.BackHandler
import sbtbiswas.AidenOnTheGo.ui.theme.rememberAidenFullSheetState
import androidx.compose.animation.*
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.CompareArrows
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.models.*
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import sbtbiswas.AidenOnTheGo.features.shared.AidenStillBottomSheet
import sbtbiswas.AidenOnTheGo.navigation.LocalAidenShowsUpNavigation
import sbtbiswas.AidenOnTheGo.persistence.AidenReadSnapshotKeys
import sbtbiswas.AidenOnTheGo.ui.theme.AidenActivityDot
import sbtbiswas.AidenOnTheGo.ui.theme.AidenEmptyState
import sbtbiswas.AidenOnTheGo.ui.theme.AidenPrimaryButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonList
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTonalButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReadableWidth
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import java.util.UUID
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.platform.LocalResources
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.ui.theme.AidenButtonDefaults

/**
 * Live branch-comparison transport for [AidenGitScreen]: [AidenRemoteClient.compareGit]
 * names the comparison, and [AidenRemoteClient.gitComparisonDiff] loads each
 * file's diff only when its row is expanded. Replies are checked against the
 * pairing that asked for them so a switched host never receives stale data.
 */
internal class AidenRemoteGitComparisonDiffTransport(
    private val coordinator: AidenRemoteCoordinator,
    private val client: AidenRemoteClient,
    private val instanceId: String?,
    private val missingComparisonMessage: String,
    private val missingDiffMessage: String
) : AidenGitComparisonTransport {
    private fun requireAuthority() {
        if (!coordinator.holdsReadAuthority(client, instanceId)) {
            throw AidenRemoteClientException.InstallationChanged
        }
    }

    override suspend fun loadComparisonDiff(
        workspaceId: String,
        baseRef: String,
        headRef: String
    ): AidenGitComparisonData {
        requireAuthority()
        val result = client.compareGit(workspaceId, baseRef)
        requireAuthority()
        val comparison = result.comparison ?: error(missingComparisonMessage)
        return AidenGitComparisonData.from(comparison)
    }

    override suspend fun loadComparisonFileDiff(
        workspaceId: String,
        comparisonId: String,
        fileId: String
    ): AidenGitDiff? {
        requireAuthority()
        val result = client.gitComparisonDiff(workspaceId, comparisonId, fileId)
        requireAuthority()
        return result.diff ?: error(missingDiffMessage)
    }
}

/**
 * The text shown for one unified-diff line. "Symbols and color" keeps the line as sent,
 * including its leading `+`, `-` or space marker; color-only drops that marker for edits
 * and context lines while keeping headers and hunk names intact, matching iOS
 * `AidenGitDiffLine.body`.
 */
internal fun aidenDiffDisplayLine(
    line: String,
    kind: AidenDiffLineKind,
    symbols: Boolean
): String {
    if (symbols) return line
    return when (kind) {
        AidenDiffLineKind.ADDITION,
        AidenDiffLineKind.DELETION,
        AidenDiffLineKind.CONTEXT ->
            if (line.startsWith("+") || line.startsWith("-") || line.startsWith(" ")) line.drop(1) else line
        AidenDiffLineKind.HEADER,
        AidenDiffLineKind.HUNK -> line
    }
}

/** Monotonic generation guard preventing stale diff responses from overwriting newer taps. */
class AidenGitDiffGenerationGuard {
    private var generation = 0

    fun next(): Int {
        generation += 1
        return generation
    }

    fun isCurrent(token: Int): Boolean = token == generation

    fun invalidate() {
        generation += 1
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun AidenGitAdaptiveBottomSheet(
    onDismissRequest: () -> Unit,
    content: @Composable () -> Unit
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    if (reduceMotion) {
        AidenStillBottomSheet(
            onDismiss = onDismissRequest,
            containerColor = palette.canvas,
            showsDragHandle = false
        ) {
            content()
        }
    } else {
        ModalBottomSheet(
            onDismissRequest = onDismissRequest,
            sheetState = rememberAidenFullSheetState(),
            containerColor = palette.canvas,
            dragHandle = null,
            sheetGesturesEnabled = AidenUi.ScrollableSheetGesturesEnabled
        ) {
            content()
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenGitScreen(
    workspaceId: String,
    coordinator: AidenRemoteCoordinator,
    onNavigateBack: () -> Unit,
    /** Opens the commit sheet once, when a fresh review allows a commit (a run card's Commit). */
    opensCommitWhenReady: Boolean = false,
    /** Loads the branch comparison; null falls back to the coordinator's client for the summary. */
    comparisonTransport: AidenGitComparisonTransport? = null
) {
    val palette = AidenTheme.palette
    val showsUp = LocalAidenShowsUpNavigation.current
    val resources = LocalResources.current
    val scope = rememberCoroutineScope()
    val client = coordinator.client.collectAsStateWithLifecycle().value

    val instanceId = coordinator.activeInstanceId
    val snapshots = coordinator.readSnapshotCache
    // The last review of this Workspace renders at once. Its snapshot id is stale until a
    // fresh read lands, so actions that send it (commit, diffs, checkout, push) wait for that.
    var gitReviewResult by remember(workspaceId, instanceId) {
        mutableStateOf(
            instanceId?.let { snapshots.load(it, AidenReadSnapshotKeys.gitReview(workspaceId), AidenGitResult.serializer()) }
        )
    }
    var reviewIsFresh by remember(workspaceId, instanceId) { mutableStateOf(false) }
    var selectedDiff by remember { mutableStateOf<AidenGitDiff?>(null) }
    val diffGuard = remember(workspaceId, instanceId) { AidenGitDiffGenerationGuard() }
    var loadingDiffFileId by remember(workspaceId, instanceId) { mutableStateOf<String?>(null) }
    BackHandler(enabled = selectedDiff != null) {
        diffGuard.invalidate()
        loadingDiffFileId = null
        selectedDiff = null
    }
    var isLoading by remember { mutableStateOf(true) }
    var reviewLoadFailed by remember { mutableStateOf(false) }
    var lastError by remember { mutableStateOf<String?>(null) }
    // Git writes can be refused (conflicts, dirty trees, remotes), so they are never
    // shown as done early; the branch card carries an in-place pending label instead.
    var pendingOperation by remember { mutableStateOf<String?>(null) }

    // Last operation for retry
    var lastFailedOperation by remember { mutableStateOf<(() -> Unit)?>(null) }
    var lastIdempotencyKey by remember { mutableStateOf(UUID.randomUUID()) }

    // Sheets & Dialogs (commitMessage hoisted above showCommitSheet so dismissing keeps the draft)
    var showCommitSheet by remember { mutableStateOf(false) }
    var commitMessage by rememberSaveable(workspaceId, instanceId) { mutableStateOf("") }
    var showBranchSheet by remember { mutableStateOf(false) }
    var showPushDialog by remember { mutableStateOf(false) }
    var showCompareDialog by remember { mutableStateOf(false) }
    var comparisonBase by remember { mutableStateOf<String?>(null) }
    var showWorktreesSheet by remember { mutableStateOf(false) }
    var commitScope by remember(workspaceId, instanceId) { mutableStateOf(AidenGitCommitScope.ALL_CHANGES) }
    var selectedFileIds by remember(workspaceId, instanceId) { mutableStateOf(emptySet<String>()) }
    var pushCapability by remember { mutableStateOf<AidenGitPushCapability?>(null) }
    var pushRemote by remember { mutableStateOf("origin") }
    var pushBranch by remember { mutableStateOf("") }
    var isCheckingPush by remember { mutableStateOf(false) }
    var isOperating by remember { mutableStateOf(false) }

    fun refreshGit() {
        diffGuard.invalidate()
        loadingDiffFileId = null
        if (client != null) {
            val requestClient = client
            val requestInstance = instanceId
            isLoading = true
            reviewLoadFailed = false
            scope.launch {
                try {
                    val res = requestClient.gitReview(workspaceId)
                    // A pairing removed or switched mid-read must not get this response back.
                    if (!coordinator.storeReadSnapshotIfCurrent(requestClient, requestInstance, AidenReadSnapshotKeys.gitReview(workspaceId), res, AidenGitResult.serializer())) return@launch
                    gitReviewResult = res
                    reviewIsFresh = true
                    lastError = null
                } catch (e: Exception) {
                    if (e is kotlinx.coroutines.CancellationException) throw e
                    reviewLoadFailed = true
                    lastError = e.localizedMessage
                } finally {
                    isLoading = false
                }
            }
        } else {
            isLoading = false
        }
    }

    /** Runs one Git write with a pending label, then rereads the review. */
    fun runGitOperation(label: String, onFailure: (Exception) -> Unit = {}, write: suspend () -> Unit) {
        if (pendingOperation != null) return
        pendingOperation = label
        scope.launch {
            try {
                write()
                lastError = null
                // The write moved the repository on; snapshot actions wait for the reread.
                reviewIsFresh = false
                refreshGit()
            } catch (e: Exception) {
                if (e is kotlinx.coroutines.CancellationException) throw e
                lastError = e.localizedMessage
                onFailure(e)
            } finally {
                pendingOperation = null
            }
        }
    }

    LaunchedEffect(client, workspaceId) {
        refreshGit()
    }

    val review = gitReviewResult?.review
    val reviewFiles = review?.files.orEmpty()
    val selection = AidenGitCommitSelection(commitScope, selectedFileIds).resolved(reviewFiles)
    val includedIds = selection.includedIds(reviewFiles)
    val scopeNotice = aidenGitCommitScopeNoticeText(selection.scope, reviewFiles, selection.selectedIds)
    val missingComparisonMessage = stringResource(R.string.git_comparison_missing_result)
    val missingDiffMessage = stringResource(R.string.git_comparison_diff_missing_result)
    val effectiveComparisonTransport = comparisonTransport ?: remember(
        coordinator,
        client,
        instanceId,
        missingComparisonMessage,
        missingDiffMessage
    ) {
        client?.let { activeClient ->
            AidenRemoteGitComparisonDiffTransport(
                coordinator = coordinator,
                client = activeClient,
                instanceId = instanceId,
                missingComparisonMessage = missingComparisonMessage,
                missingDiffMessage = missingDiffMessage
            )
        }
    }
    LaunchedEffect(reviewFiles) {
        val resolved = AidenGitCommitSelection(commitScope, selectedFileIds).resolved(reviewFiles)
        commitScope = resolved.scope
        selectedFileIds = resolved.selectedIds
    }
    val canCommit = gitReviewResult?.canCommitReviewedChanges == true && reviewIsFresh && !isOperating && pendingOperation == null
    val commitUnavailableReason = if (review != null && gitReviewResult?.capability?.allowed != true) {
        gitReviewResult?.capability?.reason ?: stringResource(R.string.git_commit_unavailable)
    } else null
    val diffColors = aidenDiffColors(palette)
    // Commit from a run's card: never commits, only opens the sheet over a fresh review.
    var commitRequestPending by rememberSaveable(workspaceId) { mutableStateOf(opensCommitWhenReady) }
    LaunchedEffect(commitRequestPending, canCommit, reviewIsFresh) {
        if (commitRequestPending && reviewIsFresh) {
            commitRequestPending = false
            if (canCommit) showCommitSheet = true
        }
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text(if (selectedDiff != null) selectedDiff!!.displayPath else stringResource(R.string.git_review_title), fontWeight = FontWeight.Bold) },
                navigationIcon = {
                    if (showsUp || selectedDiff != null) {
                        IconButton(
                            onClick = {
                                if (selectedDiff != null) {
                                    diffGuard.invalidate()
                                    loadingDiffFileId = null
                                    selectedDiff = null
                                } else {
                                    onNavigateBack()
                                }
                            }
                        ) {
                            Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = stringResource(R.string.action_back), tint = palette.foreground)
                        }
                    }
                },
                actions = {
                    if (selectedDiff == null) {
                        IconButton(onClick = { refreshGit() }) {
                            Icon(Icons.Default.Refresh, contentDescription = stringResource(R.string.action_refresh), tint = palette.foreground)
                        }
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
        val diff = selectedDiff
        if (diff != null) {
            // Unified Diff View
            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .padding(padding)
            ) {
                if (diff.truncated) {
                    Surface(
                        color = palette.warning.copy(alpha = 0.15f),
                        modifier = Modifier.fillMaxWidth()
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            modifier = Modifier.padding(horizontal = 16.dp, vertical = 6.dp)
                        ) {
                            Icon(Icons.Default.Warning, contentDescription = null, tint = palette.warning, modifier = Modifier.size(16.dp))
                            Spacer(modifier = Modifier.width(8.dp))
                            Text(stringResource(R.string.git_diff_truncated), style = MaterialTheme.typography.bodySmall, color = palette.foreground)
                        }
                    }
                }

                SelectionContainer(
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f)
                ) {
                    AidenGitDiffText(
                        diff = diff,
                        showTruncatedNotice = false,
                        modifier = Modifier.fillMaxSize()
                    )
                }
            }
        } else {
            // Main Review & Tools view
            PullToRefreshBox(
                isRefreshing = isLoading && review != null,
                onRefresh = { refreshGit() },
                modifier = Modifier
                    .fillMaxSize()
                    .padding(padding)
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxSize()
                        .aidenReadableWidth()
                ) {
                if (lastError != null) {
                    Surface(
                        color = palette.danger.copy(alpha = 0.15f),
                        modifier = Modifier.fillMaxWidth()
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp)
                        ) {
                            Icon(Icons.Default.Error, contentDescription = null, tint = palette.danger, modifier = Modifier.size(16.dp))
                            Spacer(modifier = Modifier.width(8.dp))
                            Text(
                                text = lastError!!,
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.dangerText,
                                modifier = Modifier.weight(1f)
                            )
                            if (lastFailedOperation != null) {
                                TextButton(contentPadding = AidenButtonDefaults.TextContentPadding,
                                    onClick = {
                                        lastFailedOperation?.invoke()
                                    }
                                ) {
                                    Text(stringResource(R.string.action_retry), color = palette.accentText, fontWeight = FontWeight.Bold)
                                }
                            }
                        }
                    }
                }

                if (review == null) {
                    if (isLoading || (!reviewLoadFailed && client != null)) {
                        AidenSkeletonList(count = 6, loadingDescription = stringResource(R.string.git_loading_changes))
                    } else {
                        AidenEmptyState(
                            icon = Icons.Default.CloudOff,
                            title = stringResource(R.string.git_changes_unavailable),
                            body = if (client == null) stringResource(R.string.git_changes_connect) else stringResource(R.string.git_changes_read_failed),
                            modifier = Modifier.fillMaxWidth().padding(top = 32.dp),
                            action = if (client != null) {
                                { AidenTonalButton(text = stringResource(R.string.action_try_again), onClick = { refreshGit() }) }
                            } else null
                        )
                    }
                }
                if (review != null) {
                    // Branch & Info Card
                    Card(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 16.dp, vertical = 8.dp),
                        colors = CardDefaults.cardColors(containerColor = palette.raised),
                        shape = MaterialTheme.shapes.medium
                    ) {
                        Column(modifier = Modifier.padding(14.dp)) {
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Icon(Icons.Default.ForkRight, contentDescription = null, tint = palette.accent)
                                Spacer(modifier = Modifier.width(8.dp))
                                Text(
                                    text = stringResource(R.string.git_branch_label, review.branch),
                                    style = MaterialTheme.typography.titleMedium,
                                    fontWeight = FontWeight.Bold,
                                    color = palette.foreground,
                                    modifier = Modifier.weight(1f)
                                )
                                Surface(
                                    color = if (review.uncommitted > 0) palette.warning.copy(alpha = 0.15f) else palette.success.copy(alpha = 0.15f),
                                    shape = MaterialTheme.shapes.small
                                ) {
                                    Text(
                                        text = if (review.uncommitted > 0) pluralStringResource(R.plurals.git_uncommitted_count, review.uncommitted, review.uncommitted) else stringResource(R.string.git_clean),
                                        style = MaterialTheme.typography.labelMedium,
                                        color = if (review.uncommitted > 0) palette.warningText else palette.successText,
                                        modifier = Modifier.padding(horizontal = 8.dp, vertical = 4.dp),
                                        fontWeight = FontWeight.Bold
                                    )
                                }
                            }

                            val status = pendingOperation
                                ?: if (loadingDiffFileId != null) stringResource(R.string.git_loading_diff)
                                else if (!reviewIsFresh && isLoading) stringResource(R.string.git_checking_changes)
                                else null
                            if (status != null) {
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    modifier = Modifier
                                        .padding(top = 8.dp)
                                        .semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite }
                                ) {
                                    AidenActivityDot(color = palette.secondary, size = 6.dp)
                                    Spacer(modifier = Modifier.width(8.dp))
                                    Text(status, style = MaterialTheme.typography.bodySmall, color = palette.secondary)
                                }
                            }

                            Spacer(modifier = Modifier.height(12.dp))

                            AidenGitActionBar(
                                pushInFlight = isCheckingPush,
                                onBranch = { showBranchSheet = true },
                                onPush = {
                                    if (client != null && !isCheckingPush && reviewIsFresh && pendingOperation == null) {
                                        isCheckingPush = true
                                        scope.launch {
                                            try {
                                                val cap = client.gitPushCapability(workspaceId)
                                                pushCapability = cap.pushCapability
                                                pushRemote = cap.pushCapability?.remote ?: "origin"
                                                pushBranch = cap.pushCapability?.branch ?: review.branch
                                                showPushDialog = true
                                            } catch (e: Exception) {
                                                lastError = e.localizedMessage
                                            } finally {
                                                isCheckingPush = false
                                            }
                                        }
                                    }
                                },
                                onCompare = { showCompareDialog = true },
                                onWorktrees = { showWorktreesSheet = true }
                            )
                        }
                    }

                    // Changed files or Clean state
                    if (review.files.isEmpty()) {
                        Box(
                            modifier = Modifier
                                .weight(1f)
                                .fillMaxWidth()
                                .padding(40.dp),
                            contentAlignment = Alignment.Center
                        ) {
                            AidenGitEmptyReview(review = review, capability = gitReviewResult?.capability)
                        }
                    } else {
                        LazyColumn(
                            modifier = Modifier
                                .weight(1f)
                                .fillMaxWidth(),
                            contentPadding = PaddingValues(horizontal = 16.dp, vertical = 4.dp)
                        ) {
                            items(review.files, key = { it.id }) { file ->
                                val fileIncluded = file.id in includedIds
                                val reviewFile = remember(file) { AidenGitReviewFile.from(file) }
                                val isFetchingThisDiff = loadingDiffFileId == file.id
                                Card(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .padding(vertical = 3.dp)
                                        .clip(MaterialTheme.shapes.small)
                                        .clickable(enabled = reviewIsFresh) {
                                            val activeClient = client ?: return@clickable
                                            val requestGeneration = diffGuard.next()
                                            loadingDiffFileId = file.id
                                            lastError = null
                                            scope.launch {
                                                try {
                                                    val snapshotId = gitReviewResult?.snapshotId ?: ""
                                                    val res = activeClient.gitDiff(workspaceId, snapshotId, file.id)
                                                    if (diffGuard.isCurrent(requestGeneration)) {
                                                        selectedDiff = res.diff
                                                    }
                                                } catch (e: Exception) {
                                                    if (e is kotlinx.coroutines.CancellationException) throw e
                                                    if (diffGuard.isCurrent(requestGeneration)) {
                                                        lastError = e.localizedMessage
                                                    }
                                                } finally {
                                                    if (diffGuard.isCurrent(requestGeneration)) {
                                                        loadingDiffFileId = null
                                                    }
                                                }
                                            }
                                        },
                                    colors = CardDefaults.cardColors(containerColor = palette.raised),
                                    shape = MaterialTheme.shapes.small
                                ) {
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        modifier = Modifier.padding(horizontal = 12.dp, vertical = 12.dp)
                                    ) {
                                        Icon(
                                            imageVector = if (fileIncluded) Icons.Default.Check else Icons.Default.Remove,
                                            contentDescription = stringResource(
                                                if (fileIncluded) R.string.git_file_included else R.string.git_file_not_included
                                            ),
                                            tint = if (fileIncluded) palette.foreground else palette.secondary,
                                            modifier = Modifier.size(18.dp)
                                        )
                                        Spacer(modifier = Modifier.width(8.dp))
                                        Row(
                                            verticalAlignment = Alignment.CenterVertically,
                                            modifier = Modifier.weight(1f).alpha(if (fileIncluded) 1f else 0.55f)
                                        ) {
                                            Column(modifier = Modifier.weight(1f)) {
                                                Text(
                                                    text = reviewFile.fileName,
                                                    style = MaterialTheme.typography.bodyMedium,
                                                    color = palette.foreground,
                                                    maxLines = 1,
                                                    overflow = TextOverflow.MiddleEllipsis
                                                )
                                                Row(
                                                    verticalAlignment = Alignment.CenterVertically,
                                                    horizontalArrangement = Arrangement.spacedBy(4.dp)
                                                ) {
                                                    Text(
                                                        text = stringResource(reviewFile.change.titleRes),
                                                        style = MaterialTheme.typography.bodySmall,
                                                        color = aidenGitChangeToneColor(reviewFile.change, palette),
                                                        maxLines = 1
                                                    )
                                                    reviewFile.folder?.let { folder ->
                                                        Text(
                                                            text = "· $folder",
                                                            style = MaterialTheme.typography.bodySmall,
                                                            color = palette.secondary,
                                                            maxLines = 1,
                                                            overflow = TextOverflow.StartEllipsis
                                                        )
                                                    }
                                                }
                                            }
                                            Spacer(modifier = Modifier.width(8.dp))
                                            if (isFetchingThisDiff) {
                                                AidenActivityDot(
                                                    color = palette.accent,
                                                    size = 8.dp,
                                                    contentDescription = stringResource(R.string.git_loading_diff)
                                                )
                                            } else if (file.additions != null || file.deletions != null) {
                                                Row(verticalAlignment = Alignment.CenterVertically) {
                                                    file.additions?.let { adds ->
                                                        Text("+$adds", color = diffColors.additionInk, style = MaterialTheme.typography.labelSmall, fontWeight = FontWeight.Bold)
                                                        Spacer(modifier = Modifier.width(4.dp))
                                                    }
                                                    file.deletions?.let { dels ->
                                                        Text("-$dels", color = diffColors.deletionInk, style = MaterialTheme.typography.labelSmall, fontWeight = FontWeight.Bold)
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        // Commit Bottom Bar
                        Surface(
                            color = palette.canvas,
                            shadowElevation = 8.dp,
                            modifier = Modifier.fillMaxWidth()
                        ) {
                            AidenGitCommitAction(
                                result = gitReviewResult,
                                isFresh = reviewIsFresh,
                                isOperating = isOperating,
                                pendingOperation = pendingOperation,
                                onClick = { showCommitSheet = true },
                                includedFileCount = includedIds.size,
                                canCommitScope = includedIds.isNotEmpty(),
                                notice = scopeNotice
                            )
                        }
                    }
                }
            }
            }
        }
    }

    // --- Commit Sheet ---
    if (showCommitSheet && gitReviewResult != null) {
        var showConfirmDialog by remember { mutableStateOf(false) }
        val sheetFiles = review?.files.orEmpty()
        val sheetSelection = AidenGitCommitSelection(commitScope, selectedFileIds).resolved(sheetFiles)
        val sheetIncludedIds = sheetSelection.includedIds(sheetFiles)
        val sheetNotice = aidenGitCommitScopeNoticeText(sheetSelection.scope, sheetFiles, sheetSelection.selectedIds)
        val canSubmit = canCommit && AidenGitReviewRules.canCommitFiles(commitMessage, sheetIncludedIds, sheetFiles)

        AidenGitAdaptiveBottomSheet(
            onDismissRequest = { showCommitSheet = false }
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .navigationBarsPadding()
                    .imePadding()
                    .padding(20.dp)
            ) {
                Text(
                    text = stringResource(R.string.git_commit_changes),
                    style = MaterialTheme.typography.titleLarge,
                    fontWeight = FontWeight.Bold,
                    color = palette.foreground
                )
                Spacer(modifier = Modifier.height(12.dp))

                lastError?.let { error ->
                    Surface(
                        color = palette.danger.copy(alpha = 0.14f),
                        shape = MaterialTheme.shapes.small,
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(bottom = 10.dp)
                            .semantics { liveRegion = LiveRegionMode.Polite }
                    ) {
                        Text(
                            text = error,
                            style = MaterialTheme.typography.bodySmall,
                            color = palette.dangerText,
                            modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp)
                        )
                    }
                }

                TextField(
                    colors = sbtbiswas.AidenOnTheGo.ui.theme.aidenTextFieldColors(),
                    value = commitMessage,
                    onValueChange = { commitMessage = it },
                    label = { Text(stringResource(R.string.git_commit_message)) },
                    placeholder = { Text(stringResource(R.string.git_commit_message_placeholder)) },
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(120.dp),
                    maxLines = 5
                )

                Spacer(modifier = Modifier.height(12.dp))

                if (AidenGitCommitScope.hasStagedFiles(sheetFiles)) {
                    Text(
                        text = stringResource(R.string.git_scope_section),
                        style = MaterialTheme.typography.labelLarge,
                        fontWeight = FontWeight.SemiBold,
                        color = palette.secondary
                    )
                    Spacer(modifier = Modifier.height(6.dp))
                    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        AidenGitCommitScopeOption(
                            title = stringResource(AidenGitCommitScope.ALL_CHANGES.titleRes),
                            selected = sheetSelection.scope == AidenGitCommitScope.ALL_CHANGES,
                            onClick = {
                                commitScope = AidenGitCommitScope.ALL_CHANGES
                                selectedFileIds = emptySet()
                            }
                        )
                        AidenGitCommitScopeOption(
                            title = stringResource(AidenGitCommitScope.STAGED_ONLY.titleRes),
                            subtitle = stringResource(R.string.git_stage_reviewed_only),
                            selected = sheetSelection.scope == AidenGitCommitScope.STAGED_ONLY,
                            onClick = { commitScope = AidenGitCommitScope.STAGED_ONLY }
                        )
                    }
                    Spacer(modifier = Modifier.height(12.dp))
                }

                sheetNotice?.let { notice ->
                    Text(
                        text = notice,
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.secondary
                    )
                    Spacer(modifier = Modifier.height(8.dp))
                }

                commitUnavailableReason?.let { reason ->
                    Text(reason, style = MaterialTheme.typography.bodySmall, color = palette.secondary)
                    Spacer(modifier = Modifier.height(8.dp))
                }

                AidenPrimaryButton(
                    text = stringResource(R.string.git_review_and_commit),
                    onClick = { if (canSubmit) showConfirmDialog = true },
                    modifier = Modifier.fillMaxWidth(),
                    enabled = canSubmit
                )
            }

            if (showConfirmDialog) {
                AidenWorkspaceAlertDialog(
                    title = stringResource(R.string.git_confirm_commit),
                    onDismissRequest = { showConfirmDialog = false },
                    confirmText = if (canSubmit) stringResource(R.string.git_commit) else null,
                    onConfirm = confirm@{
                        if (!canSubmit) {
                            return@confirm
                        }
                        showConfirmDialog = false
                        showCommitSheet = false
                        val snapshotId = gitReviewResult?.snapshotId ?: return@confirm
                        val key = UUID.randomUUID()
                        lastIdempotencyKey = key
                        val message = commitMessage.trim()
                        val stagedOnly = sheetSelection.scope.stagedOnly
                        var op: (() -> Unit)? = null
                        op = {
                            if (client != null) {
                                isOperating = true
                                runGitOperation(
                                    label = resources.getString(R.string.git_committing),
                                    onFailure = { lastFailedOperation = op }
                                ) {
                                    try {
                                        client.commitGit(
                                            workspaceId = workspaceId,
                                            snapshotId = snapshotId,
                                            message = message,
                                            stagedOnly = stagedOnly,
                                            idempotencyKey = key
                                        )
                                        commitMessage = ""
                                        lastFailedOperation = null
                                        commitScope = AidenGitCommitScope.ALL_CHANGES
                                        selectedFileIds = emptySet()
                                    } finally {
                                        isOperating = false
                                    }
                                }
                            }
                        }
                        op.invoke()
                    }
                ) {
                    Text(stringResource(R.string.git_commit_confirm_body, review?.branch.orEmpty(), commitMessage.trim()))
                }
            }
        }
    }

    // --- Branch Selector Sheet ---
    if (showBranchSheet) {
        var branchesResult by remember {
            mutableStateOf(instanceId?.let { snapshots.load(it, AidenReadSnapshotKeys.gitBranches(workspaceId), AidenGitBranches.serializer()) })
        }
        var branchSheetError by remember { mutableStateOf<String?>(null) }
        var showNewBranchDialog by remember { mutableStateOf(false) }
        var branchToCheckout by remember { mutableStateOf<String?>(null) }

        LaunchedEffect(Unit) {
            if (client != null) {
                val requestClient = client
                val requestInstance = instanceId
                try {
                    val res = requestClient.gitBranches(workspaceId)
                    if (!coordinator.holdsReadAuthority(requestClient, requestInstance)) return@LaunchedEffect
                    branchesResult = res.branches
                    branchSheetError = null
                    res.branches?.let { branches ->
                        coordinator.storeReadSnapshotIfCurrent(requestClient, requestInstance, AidenReadSnapshotKeys.gitBranches(workspaceId), branches, AidenGitBranches.serializer())
                    }
                } catch (e: Exception) {
                    if (e is kotlinx.coroutines.CancellationException) throw e
                    branchSheetError = e.localizedMessage
                    if (branchesResult == null) lastError = e.localizedMessage
                }
            }
        }

        AidenGitAdaptiveBottomSheet(
            onDismissRequest = { showBranchSheet = false }
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .navigationBarsPadding()
                    .padding(20.dp)
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.fillMaxWidth()
                ) {
                    Text(
                        text = stringResource(R.string.git_branches_title),
                        style = MaterialTheme.typography.titleLarge,
                        fontWeight = FontWeight.Bold,
                        color = palette.foreground,
                        modifier = Modifier.weight(1f)
                    )
                    TextButton(contentPadding = AidenButtonDefaults.TextContentPadding, onClick = { showNewBranchDialog = true }) {
                        Icon(Icons.Default.Add, contentDescription = null, tint = palette.accent)
                        Spacer(modifier = Modifier.width(4.dp))
                        Text(stringResource(R.string.git_new_branch), color = palette.accentText, fontWeight = FontWeight.Bold)
                    }
                }

                Spacer(modifier = Modifier.height(12.dp))

                (branchSheetError ?: lastError)?.let { error ->
                    Surface(
                        color = palette.danger.copy(alpha = 0.14f),
                        shape = MaterialTheme.shapes.small,
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(bottom = 10.dp)
                            .semantics { liveRegion = LiveRegionMode.Polite }
                    ) {
                        Text(
                            text = error,
                            style = MaterialTheme.typography.bodySmall,
                            color = palette.dangerText,
                            modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp)
                        )
                    }
                }

                val branches = branchesResult?.branches ?: emptyList()
                val current = branchesResult?.current ?: review?.branch ?: ""

                if (branchesResult == null && branchSheetError == null && client != null) {
                    AidenSkeletonList(count = 4, loadingDescription = stringResource(R.string.git_loading_branches))
                }
                LazyColumn(
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f, fill = false)
                ) {
                    items(branches, key = { it }) { branch ->
                        Card(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(vertical = 3.dp)
                                .clip(MaterialTheme.shapes.small)
                                .clickable(enabled = reviewIsFresh && pendingOperation == null) {
                                    if (branch != current) {
                                        branchToCheckout = branch
                                    }
                                },
                            colors = CardDefaults.cardColors(
                                containerColor = if (branch == current) palette.accent.copy(alpha = 0.15f) else palette.raised
                            ),
                            shape = MaterialTheme.shapes.small
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                modifier = Modifier.padding(12.dp)
                            ) {
                                Icon(
                                    Icons.Default.ForkRight,
                                    contentDescription = null,
                                    tint = if (branch == current) palette.accent else palette.secondary
                                )
                                Spacer(modifier = Modifier.width(10.dp))
                                Text(
                                    text = branch,
                                    style = MaterialTheme.typography.bodyMedium,
                                    fontWeight = if (branch == current) FontWeight.Bold else FontWeight.Normal,
                                    color = palette.foreground,
                                    modifier = Modifier.weight(1f)
                                )
                                if (branch == current) {
                                    Icon(Icons.Default.Check, contentDescription = stringResource(R.string.git_active_branch_cd), tint = palette.accent)
                                }
                            }
                        }
                    }
                }
            }

            // Checkout branch confirmation
            if (branchToCheckout != null) {
                val targetBranch = branchToCheckout!!
                AidenWorkspaceAlertDialog(
                    title = stringResource(R.string.git_checkout_title),
                    onDismissRequest = { branchToCheckout = null },
                    confirmText = stringResource(R.string.git_checkout),
                    onConfirm = {
                        val branch = targetBranch
                        branchToCheckout = null
                        showBranchSheet = false
                        val snapshotId = gitReviewResult?.snapshotId ?: ""
                        if (client != null) {
                            runGitOperation(resources.getString(R.string.git_switching_to, branch)) {
                                client.checkoutGitBranch(workspaceId, branch, snapshotId)
                            }
                        }
                    }
                ) {
                    Text(stringResource(R.string.git_checkout_body, targetBranch))
                }
            }

            // Create new branch dialog
            if (showNewBranchDialog) {
                var newBranchName by remember { mutableStateOf("") }
                var startPoint by remember { mutableStateOf(review?.branch ?: "main") }

                AidenWorkspaceAlertDialog(
                    title = stringResource(R.string.git_create_branch_title),
                    onDismissRequest = { showNewBranchDialog = false },
                    confirmText = stringResource(R.string.action_create),
                    onConfirm = {
                        val name = newBranchName.trim()
                        val start = startPoint.trim()
                        if (name.isNotEmpty()) {
                            showNewBranchDialog = false
                            showBranchSheet = false
                            if (client != null) {
                                runGitOperation(resources.getString(R.string.git_creating_branch, name)) {
                                    client.createGitBranch(workspaceId, name, start)
                                }
                            }
                        }
                    }
                ) {
                    Column {
                        TextField(
                            colors = sbtbiswas.AidenOnTheGo.ui.theme.aidenTextFieldColors(),
                            value = newBranchName,
                            onValueChange = { newBranchName = it },
                            label = { Text(stringResource(R.string.git_branch_name)) },
                            singleLine = true,
                            modifier = Modifier.fillMaxWidth()
                        )
                        Spacer(modifier = Modifier.height(8.dp))
                        TextField(
                            colors = sbtbiswas.AidenOnTheGo.ui.theme.aidenTextFieldColors(),
                            value = startPoint,
                            onValueChange = { startPoint = it },
                            label = { Text(stringResource(R.string.git_start_point)) },
                            singleLine = true,
                            modifier = Modifier.fillMaxWidth()
                        )
                    }
                }
            }
        }
    }

    // --- Push Dialog ---
    if (showPushDialog) {
        val cap = pushCapability
        AidenWorkspaceAlertDialog(
            title = stringResource(R.string.git_push_title),
            onDismissRequest = { showPushDialog = false },
            confirmText = if (cap?.allowed != false) stringResource(R.string.git_push) else null,
            onConfirm = {
                showPushDialog = false
                val snapshotId = gitReviewResult?.snapshotId ?: ""
                if (client != null) {
                    runGitOperation(resources.getString(R.string.git_pushing, pushBranch)) {
                        client.pushGit(workspaceId, snapshotId, pushRemote, pushBranch)
                    }
                }
            }
        ) {
            Column {
                if (cap?.allowed == false) {
                    Text(
                        text = stringResource(R.string.git_push_not_allowed, cap.reason ?: stringResource(R.string.git_permission_denied)),
                        color = palette.dangerText
                    )
                } else {
                    Text(stringResource(R.string.git_push_body, pushBranch, pushRemote))
                    Spacer(modifier = Modifier.height(8.dp))
                    Text(
                        text = stringResource(R.string.git_never_force_push),
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.secondary
                    )
                }
            }
        }
    }

    // --- Compare Branch (base entry, then the comparison sheet) ---
    if (showCompareDialog) {
        var baseRef by remember { mutableStateOf("main") }
        val reduceMotion = aidenReduceMotion()

        fun submitComparison() {
            val base = baseRef.trim()
            if (base.isEmpty()) return
            if (effectiveComparisonTransport == null) {
                lastError = resources.getString(R.string.git_changes_connect)
                return
            }
            showCompareDialog = false
            comparisonBase = base
        }

        val compareContent: @Composable () -> Unit = {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .navigationBarsPadding()
                    .imePadding()
                    .padding(20.dp)
            ) {
                Text(
                    text = stringResource(R.string.git_compare_title),
                    style = MaterialTheme.typography.titleLarge,
                    fontWeight = FontWeight.Bold,
                    color = palette.foreground
                )
                Spacer(modifier = Modifier.height(12.dp))
                TextField(
                    colors = sbtbiswas.AidenOnTheGo.ui.theme.aidenTextFieldColors(),
                    value = baseRef,
                    onValueChange = { baseRef = it },
                    label = { Text(stringResource(R.string.git_base_branch)) },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
                    keyboardActions = KeyboardActions(onDone = { submitComparison() }),
                    modifier = Modifier.fillMaxWidth()
                )
                Spacer(modifier = Modifier.height(16.dp))
                Row(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier.fillMaxWidth()
                ) {
                    AidenTonalButton(
                        text = stringResource(R.string.action_cancel),
                        onClick = { showCompareDialog = false },
                        modifier = Modifier.weight(1f).heightIn(min = 48.dp)
                    )
                    AidenPrimaryButton(
                        text = stringResource(R.string.git_compare),
                        onClick = { submitComparison() },
                        enabled = baseRef.trim().isNotEmpty(),
                        modifier = Modifier.weight(1f).heightIn(min = 48.dp)
                    )
                }
            }
        }

        if (reduceMotion) {
            AidenStillBottomSheet(
                onDismiss = { showCompareDialog = false },
                containerColor = palette.canvas,
                showsDragHandle = false
            ) {
                compareContent()
            }
        } else {
            ModalBottomSheet(
                onDismissRequest = { showCompareDialog = false },
                sheetState = rememberAidenFullSheetState(),
                containerColor = palette.canvas,
                dragHandle = null,
                sheetGesturesEnabled = AidenUi.ScrollableSheetGesturesEnabled
            ) {
                compareContent()
            }
        }
    }

    val activeComparisonBase = comparisonBase
    val activeComparisonTransport = effectiveComparisonTransport
    if (activeComparisonBase != null && activeComparisonTransport != null) {
        AidenGitComparisonSheet(
            workspaceId = workspaceId,
            baseRef = activeComparisonBase,
            headRef = review?.branch.orEmpty(),
            transport = activeComparisonTransport,
            onDismissRequest = { comparisonBase = null }
        )
    }

    // --- Worktrees Sheet ---
    if (showWorktreesSheet) {
        var worktreesList by remember {
            mutableStateOf(
                instanceId?.let { snapshots.load(it, AidenReadSnapshotKeys.gitWorktrees(workspaceId), AidenGitWorktrees.serializer()) }
                    ?.worktrees
            )
        }
        var worktreesSheetError by remember { mutableStateOf<String?>(null) }
        var showNewWorktreeDialog by remember { mutableStateOf(false) }

        LaunchedEffect(Unit) {
            if (client != null) {
                val requestClient = client
                val requestInstance = instanceId
                try {
                    val res = requestClient.gitWorktrees(workspaceId)
                    val fresh = res.worktrees ?: AidenGitWorktrees(worktrees = emptyList())
                    if (!coordinator.storeReadSnapshotIfCurrent(requestClient, requestInstance, AidenReadSnapshotKeys.gitWorktrees(workspaceId), fresh, AidenGitWorktrees.serializer())) return@LaunchedEffect
                    worktreesList = fresh.worktrees
                    worktreesSheetError = null
                } catch (e: Exception) {
                    if (e is kotlinx.coroutines.CancellationException) throw e
                    worktreesSheetError = e.localizedMessage
                    if (worktreesList == null) {
                        worktreesList = emptyList()
                        lastError = e.localizedMessage
                    }
                }
            }
        }

        AidenGitAdaptiveBottomSheet(
            onDismissRequest = { showWorktreesSheet = false }
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .navigationBarsPadding()
                    .padding(20.dp)
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.fillMaxWidth()
                ) {
                    Text(
                        text = stringResource(R.string.git_worktrees_title),
                        style = MaterialTheme.typography.titleLarge,
                        fontWeight = FontWeight.Bold,
                        color = palette.foreground,
                        modifier = Modifier.weight(1f)
                    )
                    TextButton(contentPadding = AidenButtonDefaults.TextContentPadding, onClick = { showNewWorktreeDialog = true }) {
                        Icon(Icons.Default.Add, contentDescription = null, tint = palette.accent)
                        Spacer(modifier = Modifier.width(4.dp))
                        Text(stringResource(R.string.git_new_worktree), color = palette.accentText, fontWeight = FontWeight.Bold)
                    }
                }

                Spacer(modifier = Modifier.height(12.dp))

                (worktreesSheetError ?: lastError)?.let { error ->
                    Surface(
                        color = palette.danger.copy(alpha = 0.14f),
                        shape = MaterialTheme.shapes.small,
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(bottom = 10.dp)
                            .semantics { liveRegion = LiveRegionMode.Polite }
                    ) {
                        Text(
                            text = error,
                            style = MaterialTheme.typography.bodySmall,
                            color = palette.dangerText,
                            modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp)
                        )
                    }
                }

                if (worktreesList == null && worktreesSheetError == null && client != null) {
                    AidenSkeletonList(count = 3, loadingDescription = stringResource(R.string.git_loading_worktrees))
                }
                LazyColumn(modifier = Modifier.weight(1f, fill = false)) {
                    items(worktreesList.orEmpty(), key = { it.id }) { wt ->
                        Card(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(vertical = 3.dp),
                            colors = CardDefaults.cardColors(containerColor = palette.raised),
                            shape = MaterialTheme.shapes.small
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                modifier = Modifier.padding(12.dp)
                            ) {
                                Icon(Icons.Default.AccountTree, contentDescription = null, tint = palette.accent)
                                Spacer(modifier = Modifier.width(10.dp))
                                Column(modifier = Modifier.weight(1f)) {
                                    Text(
                                        text = wt.name,
                                        style = MaterialTheme.typography.bodyMedium,
                                        fontWeight = FontWeight.Bold,
                                        color = palette.foreground
                                    )
                                    Text(
                                        text = stringResource(R.string.git_branch_label, wt.branch),
                                        style = MaterialTheme.typography.bodySmall,
                                        color = palette.secondary
                                    )
                                }
                                if (wt.managed) {
                                    Surface(
                                        color = palette.accent.copy(alpha = 0.15f),
                                        shape = MaterialTheme.shapes.extraSmall
                                    ) {
                                        Text(
                                            text = stringResource(R.string.git_worktree_managed),
                                            style = MaterialTheme.typography.labelSmall,
                                            color = palette.accentText,
                                            modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp)
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if (showNewWorktreeDialog) {
                var wtBranch by remember { mutableStateOf("") }
                var wtName by remember { mutableStateOf("") }

                AidenWorkspaceAlertDialog(
                    title = stringResource(R.string.git_create_worktree_title),
                    onDismissRequest = { showNewWorktreeDialog = false },
                    confirmText = stringResource(R.string.action_create),
                    onConfirm = {
                        val branch = wtBranch.trim()
                        val name = wtName.trim()
                        if (branch.isNotEmpty() && name.isNotEmpty()) {
                            showNewWorktreeDialog = false
                            showWorktreesSheet = false
                            if (client != null) {
                                runGitOperation(resources.getString(R.string.git_creating_worktree, name)) {
                                    client.createGitWorktree(workspaceId, branch, name)
                                    coordinator.refreshWorkspaces()
                                }
                            }
                        }
                    }
                ) {
                    Column {
                        TextField(
                            colors = sbtbiswas.AidenOnTheGo.ui.theme.aidenTextFieldColors(),
                            value = wtBranch,
                            onValueChange = { wtBranch = it },
                            label = { Text(stringResource(R.string.git_branch_name)) },
                            singleLine = true,
                            modifier = Modifier.fillMaxWidth()
                        )
                        Spacer(modifier = Modifier.height(8.dp))
                        TextField(
                            colors = sbtbiswas.AidenOnTheGo.ui.theme.aidenTextFieldColors(),
                            value = wtName,
                            onValueChange = { wtName = it },
                            label = { Text(stringResource(R.string.git_worktree_name)) },
                            singleLine = true,
                            modifier = Modifier.fillMaxWidth()
                        )
                    }
                }
            }
        }
    }
}

/**
 * Connected tonal action bar for the git review card. Each segment keeps its own action;
 * Push shows the activity dot while its capability check is in flight.
 */
@Composable
internal fun AidenGitActionBar(
    pushInFlight: Boolean,
    onBranch: () -> Unit,
    onPush: () -> Unit,
    onCompare: () -> Unit,
    onWorktrees: () -> Unit,
    modifier: Modifier = Modifier
) {
    val pushLabel = stringResource(R.string.git_push)
    val actions = listOf(
        Triple(stringResource(R.string.git_action_branch), Icons.Default.ForkRight, onBranch),
        Triple(pushLabel, Icons.Default.CloudUpload, onPush),
        Triple(stringResource(R.string.git_compare), Icons.AutoMirrored.Filled.CompareArrows, onCompare),
        Triple(stringResource(R.string.git_action_worktrees), Icons.Default.AccountTree, onWorktrees)
    )
    Row(
        modifier = modifier
            .fillMaxWidth()
            .height(IntrinsicSize.Min),
        horizontalArrangement = Arrangement.spacedBy(AidenShape.GroupGap)
    ) {
        actions.forEachIndexed { index, (label, icon, action) ->
            AidenConnectedActionSegment(
                index = index,
                count = actions.size,
                label = label,
                icon = icon,
                onClick = action,
                stacked = true,
                loading = label == pushLabel && pushInFlight,
                modifier = Modifier.weight(1f)
            )
        }
    }
}

/**
 * The review with no files to list: either the working tree is clean, or the computer counted
 * changes it did not share with this phone. Hidden changes are never shown as clean, and the
 * commit that they block says why.
 */
@Composable
internal fun AidenGitEmptyReview(review: AidenGitReview, capability: AidenGitCapability?) {
    val palette = AidenTheme.palette
    val hidden = review.hiddenChangeCount
    Column(horizontalAlignment = Alignment.CenterHorizontally) {
        if (hidden != null) {
            Icon(Icons.Default.VisibilityOff, contentDescription = null, tint = palette.warning, modifier = Modifier.size(56.dp))
            Spacer(modifier = Modifier.height(12.dp))
            Text(pluralStringResource(R.plurals.git_hidden_title, hidden, hidden), style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.Bold, color = palette.foreground)
            Spacer(modifier = Modifier.height(4.dp))
            Text(stringResource(R.string.git_hidden_body), style = MaterialTheme.typography.bodyMedium, color = palette.secondary)
            Spacer(modifier = Modifier.height(8.dp))
            val reason = capability?.reason?.takeIf { capability.allowed != true }
            Text(
                text = if (reason != null) stringResource(R.string.git_hidden_commit_unavailable_reason, reason) else stringResource(R.string.git_hidden_commit_unavailable),
                style = MaterialTheme.typography.bodySmall,
                color = palette.secondary
            )
        } else {
            Icon(Icons.Default.CheckCircle, contentDescription = null, tint = palette.success, modifier = Modifier.size(56.dp))
            Spacer(modifier = Modifier.height(12.dp))
            Text(stringResource(R.string.git_clean_title), style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.Bold, color = palette.foreground)
            Spacer(modifier = Modifier.height(4.dp))
            Text(stringResource(R.string.git_clean_body), style = MaterialTheme.typography.bodyMedium, color = palette.secondary)
        }
    }
}

/** The localized footnote under the files when the chosen commit scope leaves some out. */
@Composable
internal fun aidenGitCommitScopeNoticeText(
    scope: AidenGitCommitScope,
    files: List<AidenGitFile>,
    selectedIds: Set<String> = emptySet()
): String? {
    val notice = AidenGitCommitScope.noticeSpecFor(scope, files, selectedIds) ?: return null
    return pluralStringResource(notice.pluralRes, notice.count, notice.count)
}

/** A radio-style commit scope choice with a full 48dp target and a soft selected fill. */
@Composable
private fun AidenGitCommitScopeOption(
    title: String,
    selected: Boolean,
    onClick: () -> Unit,
    subtitle: String? = null
) {
    val palette = AidenTheme.palette
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 48.dp)
            .clip(MaterialTheme.shapes.small)
            .background(if (selected) palette.accent.copy(alpha = 0.14f) else MaterialTheme.colorScheme.surfaceContainerHigh)
            .selectable(selected = selected, onClick = onClick, role = Role.RadioButton)
            .padding(horizontal = 12.dp, vertical = 8.dp)
    ) {
        Icon(
            imageVector = if (selected) Icons.Default.RadioButtonChecked else Icons.Default.RadioButtonUnchecked,
            contentDescription = null,
            tint = if (selected) palette.accent else palette.secondary,
            modifier = Modifier.size(20.dp)
        )
        Spacer(Modifier.width(10.dp))
        Column(modifier = Modifier.weight(1f)) {
            Text(
                text = title,
                style = MaterialTheme.typography.bodyMedium,
                fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                color = palette.foreground
            )
            subtitle?.let { text ->
                Text(
                    text = text,
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.secondary
                )
            }
        }
    }
}

@Composable
internal fun AidenGitCommitAction(
    result: AidenGitResult?,
    isFresh: Boolean,
    isOperating: Boolean,
    pendingOperation: String?,
    includedFileCount: Int? = null,
    canCommitScope: Boolean = true,
    notice: String? = null,
    onClick: () -> Unit
) {
    val palette = AidenTheme.palette
    val fileCount = includedFileCount ?: result?.review?.files?.size ?: 0
    Column(modifier = Modifier.padding(16.dp)) {
        if (result?.capability?.allowed != true) {
            Text(
                text = result?.capability?.reason ?: stringResource(R.string.git_commit_unavailable),
                style = MaterialTheme.typography.bodySmall,
                color = palette.secondary
            )
            Spacer(modifier = Modifier.height(8.dp))
        }
        if (notice != null) {
            Text(
                text = notice,
                style = MaterialTheme.typography.bodySmall,
                color = palette.secondary
            )
            Spacer(modifier = Modifier.height(8.dp))
        }
        AidenPrimaryButton(
            text = pendingOperation ?: pluralStringResource(R.plurals.git_commit_changes_count, fileCount, fileCount),
            onClick = onClick,
            enabled = result?.canCommitReviewedChanges == true && isFresh && !isOperating && pendingOperation == null && canCommitScope,
            leadingIcon = Icons.Default.Check,
            modifier = Modifier.fillMaxWidth()
        )
    }
}
