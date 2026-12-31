package sbtbiswas.AidenOnTheGo.features.workspaces

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.CallSplit
import androidx.compose.material.icons.automirrored.outlined.Article
import androidx.compose.material.icons.automirrored.outlined.Chat
import androidx.compose.material.icons.filled.CloudOff
import androidx.compose.material.icons.filled.Commit
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Edit
import androidx.compose.material.icons.filled.FolderOpen
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.outlined.ChatBubbleOutline
import androidx.compose.material.icons.outlined.Edit
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextField
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.material3.ripple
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
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import java.time.Instant
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.remote.AidenConnectionState
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.features.shared.AidenReadPresentation
import sbtbiswas.AidenOnTheGo.features.shared.AidenStillBottomSheet
import sbtbiswas.AidenOnTheGo.models.AidenChat
import sbtbiswas.AidenOnTheGo.models.AidenChatRowState
import sbtbiswas.AidenOnTheGo.models.AidenChatSummary
import sbtbiswas.AidenOnTheGo.models.AidenInboxDuration
import sbtbiswas.AidenOnTheGo.models.AidenWorkspace
import sbtbiswas.AidenOnTheGo.models.AidenWorkspacePermission
import sbtbiswas.AidenOnTheGo.navigation.LocalAidenShowsUpNavigation
import sbtbiswas.AidenOnTheGo.ui.theme.AidenActivityDot
import sbtbiswas.AidenOnTheGo.ui.theme.AidenEmptyState
import sbtbiswas.AidenOnTheGo.ui.theme.AidenGroupOrientation
import sbtbiswas.AidenOnTheGo.ui.theme.AidenPrimaryButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSectionLabel
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSegmentedPillRow
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonList
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTonalButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.AidenWorkingIndicator
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenGroupItemShape
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReadableWidth
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.aidenTextFieldColors
import sbtbiswas.AidenOnTheGo.ui.theme.rememberAidenFullSheetState
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress

/** The tool destinations reachable from a workspace's detail page. */
enum class AidenWorkspaceDetailTool {
    FILES,
    GIT,
    ARTIFACTS;

    /**
     * Files and Git read the workspace's folder. Artifacts are saved pages the host serves by
     * workspace, so a folderless workspace still offers Artifacts.
     */
    fun isAvailable(hasFolder: Boolean): Boolean = when (this) {
        FILES, GIT -> hasFolder
        ARTIFACTS -> true
    }
}

/** Trailing status shown on a chat row inside [AidenWorkspaceDetailScreen]. */
enum class AidenWorkspaceChatRowMark {
    WORKING,
    NEEDS_YOU,
    TIME
}

/** Resolves the trailing mark for a workspace chat row from its Inbox row state. */
fun aidenWorkspaceChatRowMark(state: AidenChatRowState?): AidenWorkspaceChatRowMark = when (state) {
    AidenChatRowState.WORKING -> AidenWorkspaceChatRowMark.WORKING
    AidenChatRowState.NEEDS_APPROVAL, AidenChatRowState.NEEDS_INPUT -> AidenWorkspaceChatRowMark.NEEDS_YOU
    AidenChatRowState.IDLE, null -> AidenWorkspaceChatRowMark.TIME
}

/** Extracts active (non-idle) chat row states for [workspaceId] from Inbox chat summaries. */
fun aidenWorkspaceChatRowStates(
    summaries: List<AidenChatSummary>,
    workspaceId: String
): Map<String, AidenChatRowState> {
    val result = LinkedHashMap<String, AidenChatRowState>()
    for (summary in summaries) {
        if (summary.workspaceId != workspaceId) continue
        val state = summary.displayRowState
        if (state != AidenChatRowState.IDLE) result[summary.id] = state
    }
    return result
}

/**
 * Pure state machine for the workspace detail page's Access level switch (None, Ask, Full),
 * mirroring iOS `AidenWorkspaceAccessModel`: a new choice waits for confirmation, displays
 * optimistically while saving, and rolls back if the host refuses it.
 */
data class AidenWorkspaceAccessState(
    val saved: AidenWorkspacePermission,
    val saving: AidenWorkspacePermission? = null,
    val pending: AidenWorkspacePermission? = null
) {
    val displayed: AidenWorkspacePermission get() = saving ?: saved
    val isSaving: Boolean get() = saving != null

    fun request(permission: AidenWorkspacePermission): AidenWorkspaceAccessState =
        if (saving != null || permission == displayed) this else copy(pending = permission)

    fun cancel(): AidenWorkspaceAccessState = copy(pending = null)

    fun adopt(permission: AidenWorkspacePermission): AidenWorkspaceAccessState {
        if (saving != null) return this
        return copy(
            saved = permission,
            pending = if (pending == permission) null else pending
        )
    }

    fun beginConfirm(choice: AidenWorkspacePermission): AidenWorkspaceAccessState? {
        if (saving != null || choice == saved) return null
        return copy(saving = choice, pending = null)
    }

    fun finishConfirm(accepted: Boolean): AidenWorkspaceAccessState {
        val target = saving ?: return this
        return copy(
            saved = if (accepted) target else saved,
            saving = null
        )
    }

    companion object {
        val options: List<AidenWorkspacePermission> = listOf(
            AidenWorkspacePermission.NONE,
            AidenWorkspacePermission.ASK,
            AidenWorkspacePermission.FULL
        )
    }
}

/**
 * Workspace detail page matching iOS `AidenWorkspaceDetailView` + `AidenWorkspaceChatsView`:
 * top bar with workspace name, New Chat, and Workspace Settings menu; Files / Git / Artifacts
 * quick navigation tiles; inline Access level section; workspace chats with live working and
 * needs-you indicators plus rename/delete menu; and inline Workspace Settings sheet support.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenWorkspaceDetailScreen(
    workspace: AidenWorkspace,
    coordinator: AidenRemoteCoordinator,
    onNavigateBack: () -> Unit,
    onOpenChat: (String) -> Unit,
    onOpenFiles: (String) -> Unit,
    onOpenGit: (String) -> Unit,
    onOpenArtifacts: (String) -> Unit,
    modifier: Modifier = Modifier,
    chatRowStates: Map<String, AidenChatRowState> = emptyMap(),
    onChatUpdated: (AidenChat) -> Unit = {},
    onChatRemoved: (String) -> Unit = {},
    onWorkspaceRemoved: () -> Unit = onNavigateBack,
    initialChats: List<AidenChat>? = null
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val showsUp = LocalAidenShowsUpNavigation.current
    val resources = LocalResources.current
    val haptics = LocalAidenHaptics.current
    val scope = rememberCoroutineScope()

    val client by coordinator.client.collectAsStateWithLifecycle()
    val connectionState by coordinator.connectionState.collectAsStateWithLifecycle()
    val allWorkspaces by coordinator.workspaces.collectAsStateWithLifecycle()
    val isConnected = connectionState == AidenConnectionState.CONNECTED && client != null

    val liveWorkspace = remember(allWorkspaces, workspace) {
        allWorkspaces.firstOrNull { it.id == workspace.id } ?: workspace
    }
    val branchSubtitle = liveWorkspace.git?.branch?.takeIf { it.isNotBlank() }
        ?: liveWorkspace.branchName?.takeIf { it.isNotBlank() }

    val snackbarHostState = remember { SnackbarHostState() }
    var chats by remember(workspace.id) { mutableStateOf(initialChats) }
    var isLoadingChats by remember(workspace.id) { mutableStateOf(initialChats == null) }
    var isPullRefreshing by remember(workspace.id) { mutableStateOf(false) }
    var chatsLoadFailed by remember(workspace.id) { mutableStateOf(false) }
    var reloadToken by remember(workspace.id) { mutableIntStateOf(0) }
    var isCreatingChat by remember(workspace.id) { mutableStateOf(false) }
    var isMutatingChat by remember(workspace.id) { mutableStateOf(false) }

    var accessState by remember(workspace.id) {
        mutableStateOf(AidenWorkspaceAccessState(saved = liveWorkspace.permission))
    }
    LaunchedEffect(liveWorkspace.permission) {
        accessState = accessState.adopt(liveWorkspace.permission)
    }

    var overflowMenuOpen by remember { mutableStateOf(false) }
    var showSettingsSheet by remember { mutableStateOf(false) }
    var chatPendingRename by remember { mutableStateOf<AidenChat?>(null) }
    var renameDraft by remember { mutableStateOf("") }
    var chatPendingDelete by remember { mutableStateOf<AidenChat?>(null) }
    val now = rememberDetailNow()

    suspend fun loadChats(fromPull: Boolean = false) {
        val activeClient = client
        val capturedInstance = coordinator.activeInstanceId
        if (activeClient == null) {
            isLoadingChats = false
            isPullRefreshing = false
            if (chats == null) chatsLoadFailed = true
            return
        }
        if (fromPull) isPullRefreshing = true else isLoadingChats = true
        chatsLoadFailed = false
        try {
            val fresh = AidenChat.regularWorkspaceChats(activeClient.chats(liveWorkspace.id))
                .sortedByDescending { it.updatedAt }
            if (coordinator.client.value === activeClient && coordinator.activeInstanceId == capturedInstance) {
                chats = fresh
            }
        } catch (error: CancellationException) {
            throw error
        } catch (_: Exception) {
            if (chats == null) chatsLoadFailed = true
        } finally {
            isLoadingChats = false
            isPullRefreshing = false
        }
    }

    LaunchedEffect(liveWorkspace.id, client, coordinator.activeInstanceId, reloadToken) {
        loadChats(fromPull = false)
    }

    fun startNewChat() {
        val activeClient = client ?: return
        if (isCreatingChat || !isConnected) return
        isCreatingChat = true
        scope.launch {
            try {
                val created = activeClient.createChat(liveWorkspace.id)
                chats = listOf(created) + chats.orEmpty().filterNot { it.id == created.id }
                onChatUpdated(created)
                onOpenChat(created.id)
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                snackbarHostState.showSnackbar(
                    error.message ?: resources.getString(R.string.workspace_start_chat_failed)
                )
            } finally {
                isCreatingChat = false
            }
        }
    }

    fun confirmAccessChange(choice: AidenWorkspacePermission) {
        val started = accessState.beginConfirm(choice) ?: return
        accessState = started
        scope.launch {
            var accepted = false
            try {
                coordinator.updateWorkspace(liveWorkspace, permission = choice)
                accepted = true
                haptics.selection()
            } catch (error: CancellationException) {
                accessState = accessState.finishConfirm(accepted = false)
                throw error
            } catch (error: Exception) {
                snackbarHostState.showSnackbar(
                    error.message ?: resources.getString(R.string.workspace_detail_access_save_failed)
                )
            } finally {
                accessState = accessState.finishConfirm(accepted = accepted)
            }
        }
    }

    fun commitChatRename(target: AidenChat, newTitle: String) {
        val activeClient = client ?: return
        val trimmed = newTitle.trim()
        if (trimmed.isEmpty() || trimmed == target.title || isMutatingChat) return
        isMutatingChat = true
        scope.launch {
            try {
                val updated = activeClient.renameChat(target.id, target.revision, trimmed)
                chats = chats.orEmpty().map { if (it.id == updated.id) updated else it }
                onChatUpdated(updated)
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                snackbarHostState.showSnackbar(
                    error.message ?: resources.getString(R.string.workspace_detail_rename_chat_failed)
                )
            } finally {
                isMutatingChat = false
            }
        }
    }

    fun commitChatDelete(target: AidenChat) {
        val activeClient = client ?: return
        if (isMutatingChat) return
        isMutatingChat = true
        scope.launch {
            try {
                activeClient.removeChat(target.id, target.revision)
                chats = chats.orEmpty().filterNot { it.id == target.id }
                onChatRemoved(target.id)
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                snackbarHostState.showSnackbar(
                    error.message ?: resources.getString(R.string.workspace_detail_delete_chat_failed)
                )
            } finally {
                isMutatingChat = false
            }
        }
    }

    val presentation = AidenReadPresentation.of(
        hasContent = chats != null,
        isFetching = isLoadingChats,
        hasSettled = true,
        failed = chatsLoadFailed
    )

    Scaffold(
        modifier = modifier,
        snackbarHost = { SnackbarHost(snackbarHostState) },
        topBar = {
            TopAppBar(
                title = {
                    Column {
                        Text(
                            text = liveWorkspace.name,
                            fontWeight = FontWeight.Bold,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.semantics { heading() }
                        )
                        if (branchSubtitle != null) {
                            Text(
                                text = branchSubtitle,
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
                    IconButton(
                        onClick = { startNewChat() },
                        enabled = isConnected && !isCreatingChat
                    ) {
                        if (isCreatingChat) {
                            AidenActivityDot(
                                color = palette.accent,
                                size = 10.dp,
                                contentDescription = stringResource(R.string.workspace_opening_new_chat)
                            )
                        } else {
                            Icon(
                                Icons.Outlined.Edit,
                                contentDescription = stringResource(R.string.workspace_new_chat),
                                tint = if (isConnected) palette.foreground else palette.secondary.copy(alpha = 0.4f)
                            )
                        }
                    }
                    Box {
                        IconButton(onClick = { overflowMenuOpen = true }) {
                            Icon(
                                Icons.Default.MoreVert,
                                contentDescription = stringResource(R.string.workspace_detail_menu_cd),
                                tint = palette.foreground
                            )
                        }
                        DropdownMenu(
                            expanded = overflowMenuOpen,
                            onDismissRequest = { overflowMenuOpen = false },
                            containerColor = palette.raised
                        ) {
                            DropdownMenuItem(
                                text = { Text(stringResource(R.string.workspace_settings)) },
                                leadingIcon = { Icon(Icons.Default.Settings, contentDescription = null) },
                                onClick = {
                                    overflowMenuOpen = false
                                    showSettingsSheet = true
                                },
                                modifier = Modifier.heightIn(min = 48.dp)
                            )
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
        PullToRefreshBox(
            isRefreshing = isPullRefreshing,
            onRefresh = { scope.launch { loadChats(fromPull = true) } },
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
        ) {
            LazyColumn(
                modifier = Modifier
                    .fillMaxSize()
                    .aidenReadableWidth(),
                contentPadding = PaddingValues(horizontal = AidenUi.ScreenGutter, vertical = 12.dp),
                verticalArrangement = Arrangement.spacedBy(AidenShape.GroupGap)
            ) {
                item(key = "detail-tiles") {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        AidenWorkspaceDetailTiles(
                            hasFolder = liveWorkspace.hasFolder,
                            uncommitted = liveWorkspace.git?.uncommitted ?: 0,
                            onFiles = { onOpenFiles(liveWorkspace.id) },
                            onGit = { onOpenGit(liveWorkspace.id) },
                            onArtifacts = { onOpenArtifacts(liveWorkspace.id) }
                        )
                        if (!liveWorkspace.hasFolder) {
                            Text(
                                text = stringResource(R.string.workspace_detail_no_folder_note),
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.secondary,
                                modifier = Modifier.padding(horizontal = 4.dp)
                            )
                        }
                    }
                }

                item(key = "detail-access") {
                    Column(
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                        modifier = Modifier.padding(top = 12.dp)
                    ) {
                        AidenSectionLabel(stringResource(R.string.workspace_detail_access_section))
                        AidenSegmentedPillRow(
                            options = AidenWorkspaceAccessState.options,
                            selected = accessState.displayed,
                            onSelect = { next ->
                                if (isConnected && !accessState.isSaving) {
                                    accessState = accessState.request(next)
                                }
                            },
                            label = { it.title }
                        )
                        Text(
                            text = accessState.displayed.detail,
                            style = MaterialTheme.typography.bodySmall,
                            color = palette.secondary,
                            modifier = Modifier.padding(horizontal = 4.dp)
                        )
                    }
                }

                item(key = "detail-chats-header") {
                    AidenSectionLabel(
                        text = stringResource(R.string.workspace_detail_chats_section),
                        modifier = Modifier.padding(top = 14.dp, bottom = 4.dp)
                    )
                }

                when (presentation) {
                    AidenReadPresentation.SKELETON -> item(key = "detail-chats-skeleton") {
                        AidenSkeletonList(
                            count = 3,
                            supporting = false,
                            loadingDescription = stringResource(R.string.workspace_chats_loading)
                        )
                    }

                    AidenReadPresentation.FAILED -> item(key = "detail-chats-failed") {
                        AidenEmptyState(
                            icon = Icons.Default.CloudOff,
                            title = stringResource(R.string.workspace_chats_reconnect),
                            body = stringResource(R.string.workspace_detail_no_chats_body),
                            action = {
                                AidenTonalButton(
                                    text = stringResource(R.string.action_try_again),
                                    onClick = { reloadToken += 1 }
                                )
                            }
                        )
                    }

                    AidenReadPresentation.EMPTY, AidenReadPresentation.CONTENT -> {
                        val list = chats.orEmpty()
                        if (list.isEmpty()) {
                            item(key = "detail-chats-empty") {
                                Surface(
                                    color = palette.raised,
                                    shape = RoundedCornerShape(AidenShape.GroupOuter),
                                    modifier = Modifier.fillMaxWidth()
                                ) {
                                    Column(
                                        horizontalAlignment = Alignment.CenterHorizontally,
                                        verticalArrangement = Arrangement.spacedBy(10.dp),
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .padding(horizontal = 20.dp, vertical = 24.dp)
                                    ) {
                                        Icon(
                                            Icons.Outlined.ChatBubbleOutline,
                                            contentDescription = null,
                                            tint = palette.secondary,
                                            modifier = Modifier.size(32.dp)
                                        )
                                        Text(
                                            text = stringResource(R.string.workspace_detail_no_chats_title),
                                            style = MaterialTheme.typography.titleMedium,
                                            fontWeight = FontWeight.SemiBold,
                                            color = palette.foreground
                                        )
                                        Text(
                                            text = stringResource(R.string.workspace_detail_no_chats_body),
                                            style = MaterialTheme.typography.bodySmall,
                                            color = palette.secondary
                                        )
                                        AidenPrimaryButton(
                                            text = stringResource(R.string.workspace_start_chat),
                                            onClick = { startNewChat() },
                                            enabled = isConnected && !isCreatingChat
                                        )
                                    }
                                }
                            }
                        } else {
                            itemsIndexed(list, key = { _, chat -> chat.id }) { index, chat ->
                                AidenWorkspaceDetailChatRow(
                                    chat = chat,
                                    rowState = chatRowStates[chat.id],
                                    now = now,
                                    index = index,
                                    count = list.size,
                                    canMutate = isConnected && !isMutatingChat,
                                    onOpen = { onOpenChat(chat.id) },
                                    onRename = {
                                        renameDraft = chat.title
                                        chatPendingRename = chat
                                    },
                                    onDelete = { chatPendingDelete = chat }
                                )
                            }
                        }
                    }
                }

                item(key = "detail-bottom-spacer") {
                    Spacer(Modifier.height(24.dp))
                }
            }
        }
    }

    // Access level confirmation dialog
    val pendingPermission = accessState.pending
    if (pendingPermission != null) {
        AidenWorkspaceAlertDialog(
            title = stringResource(R.string.workspace_detail_access_confirm_title),
            onDismissRequest = { accessState = accessState.cancel() },
            confirmText = stringResource(R.string.workspace_detail_access_confirm_action),
            onConfirm = { confirmAccessChange(pendingPermission) }
        ) {
            Text(
                stringResource(
                    R.string.workspace_detail_access_confirm_body,
                    liveWorkspace.name,
                    pendingPermission.title,
                    pendingPermission.detail
                )
            )
        }
    }

    // Rename chat dialog
    val renameTarget = chatPendingRename
    if (renameTarget != null) {
        AidenWorkspaceAlertDialog(
            title = stringResource(R.string.workspace_detail_rename_chat_title),
            onDismissRequest = { chatPendingRename = null },
            confirmText = if (renameDraft.trim().isNotEmpty()) stringResource(R.string.action_save) else null,
            onConfirm = {
                val nextTitle = renameDraft.trim()
                chatPendingRename = null
                if (nextTitle.isNotEmpty()) commitChatRename(renameTarget, nextTitle)
            }
        ) {
            TextField(
                value = renameDraft,
                onValueChange = { renameDraft = it },
                label = { Text(stringResource(R.string.workspace_detail_chat_title_label)) },
                singleLine = true,
                colors = aidenTextFieldColors(),
                modifier = Modifier.fillMaxWidth()
            )
        }
    }

    // Delete chat confirmation dialog
    val deleteTarget = chatPendingDelete
    if (deleteTarget != null) {
        AidenWorkspaceAlertDialog(
            title = stringResource(R.string.workspace_detail_delete_chat_title),
            onDismissRequest = { chatPendingDelete = null },
            confirmText = stringResource(R.string.workspace_detail_delete_chat_confirm),
            destructive = true,
            onConfirm = {
                chatPendingDelete = null
                commitChatDelete(deleteTarget)
            }
        ) {
            Text(stringResource(R.string.workspace_detail_delete_chat_body))
        }
    }

    // Inline Workspace Settings sheet (Reduce Motion aware)
    if (showSettingsSheet) {
        val removeFromSettings: () -> Unit = {
            showSettingsSheet = false
            scope.launch {
                try {
                    if (liveWorkspace.isManagedWorktree) {
                        coordinator.removeManagedWorktree(liveWorkspace)
                    } else {
                        coordinator.removeWorkspace(liveWorkspace)
                    }
                    onWorkspaceRemoved()
                } catch (error: CancellationException) {
                    throw error
                } catch (error: Exception) {
                    snackbarHostState.showSnackbar(
                        error.message ?: if (liveWorkspace.isManagedWorktree) {
                            resources.getString(R.string.workspace_delete_worktree_failed)
                        } else {
                            resources.getString(R.string.workspace_remove_failed, liveWorkspace.name)
                        }
                    )
                }
            }
        }
        if (reduceMotion) {
            AidenStillBottomSheet(
                onDismiss = { showSettingsSheet = false },
                containerColor = palette.canvas,
                showsDragHandle = false
            ) {
                AidenWorkspaceSettingsSheet(
                    workspace = liveWorkspace,
                    coordinator = coordinator,
                    onDismiss = { showSettingsSheet = false },
                    onRemove = removeFromSettings
                )
            }
        } else {
            ModalBottomSheet(
                onDismissRequest = { showSettingsSheet = false },
                sheetState = rememberAidenFullSheetState(),
                containerColor = palette.canvas
            ) {
                AidenWorkspaceSettingsSheet(
                    workspace = liveWorkspace,
                    coordinator = coordinator,
                    onDismiss = { showSettingsSheet = false },
                    onRemove = removeFromSettings
                )
            }
        }
    }
}

@Composable
private fun AidenWorkspaceDetailTiles(
    hasFolder: Boolean,
    uncommitted: Int,
    onFiles: () -> Unit,
    onGit: () -> Unit,
    onArtifacts: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    Row(
        modifier = modifier
            .fillMaxWidth()
            .height(IntrinsicSize.Min),
        horizontalArrangement = Arrangement.spacedBy(AidenShape.GroupGap)
    ) {
        AidenWorkspaceDetailTile(
            index = 0,
            count = 3,
            label = stringResource(R.string.workspace_action_files),
            icon = Icons.Default.FolderOpen,
            enabled = AidenWorkspaceDetailTool.FILES.isAvailable(hasFolder),
            onClick = onFiles,
            modifier = Modifier.weight(1f)
        )
        AidenWorkspaceDetailTile(
            index = 1,
            count = 3,
            label = stringResource(R.string.workspaces_action_git),
            icon = Icons.Default.Commit,
            enabled = AidenWorkspaceDetailTool.GIT.isAvailable(hasFolder),
            badge = if (hasFolder && uncommitted > 0) {
                if (uncommitted > 99) "99+" else uncommitted.toString()
            } else {
                null
            },
            onClick = onGit,
            modifier = Modifier.weight(1f)
        )
        AidenWorkspaceDetailTile(
            index = 2,
            count = 3,
            label = stringResource(R.string.artifacts_title),
            icon = Icons.AutoMirrored.Outlined.Article,
            enabled = AidenWorkspaceDetailTool.ARTIFACTS.isAvailable(hasFolder),
            onClick = onArtifacts,
            modifier = Modifier.weight(1f)
        )
    }
}

@Composable
private fun AidenWorkspaceDetailTile(
    index: Int,
    count: Int,
    label: String,
    icon: ImageVector,
    enabled: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    badge: String? = null
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val interaction = remember { MutableInteractionSource() }
    val ink = if (enabled) palette.foreground else palette.secondary.copy(alpha = 0.45f)
    Surface(
        onClick = {
            haptics.selection()
            onClick()
        },
        enabled = enabled,
        shape = aidenGroupItemShape(
            index = index,
            count = count,
            outer = AidenShape.SplitOuter,
            inner = AidenShape.SplitInner,
            orientation = AidenGroupOrientation.HORIZONTAL
        ),
        color = palette.raised,
        contentColor = ink,
        interactionSource = interaction,
        modifier = modifier
            .fillMaxHeight()
            .heightIn(min = 64.dp)
            .tactilePress(interaction)
            .semantics { role = Role.Button }
    ) {
        Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(6.dp, Alignment.CenterVertically),
            modifier = Modifier.padding(horizontal = 8.dp, vertical = 12.dp)
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(4.dp)
            ) {
                Icon(icon, contentDescription = null, tint = ink, modifier = Modifier.size(20.dp))
                if (badge != null) {
                    Surface(color = palette.accent.copy(alpha = 0.14f), shape = CircleShape) {
                        Text(
                            text = badge,
                            style = MaterialTheme.typography.labelSmall,
                            fontWeight = FontWeight.SemiBold,
                            color = palette.accentText,
                            modifier = Modifier.padding(horizontal = 6.dp, vertical = 1.dp)
                        )
                    }
                }
            }
            Text(
                text = label,
                style = MaterialTheme.typography.labelMedium,
                fontWeight = FontWeight.Medium,
                color = ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun AidenWorkspaceDetailChatRow(
    chat: AidenChat,
    rowState: AidenChatRowState?,
    now: Instant,
    index: Int,
    count: Int,
    canMutate: Boolean,
    onOpen: () -> Unit,
    onRename: () -> Unit,
    onDelete: () -> Unit
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val interaction = remember { MutableInteractionSource() }
    var menuOpen by remember { mutableStateOf(false) }

    val mark = aidenWorkspaceChatRowMark(rowState)
    val renameLabel = stringResource(R.string.action_rename)
    val deleteLabel = stringResource(R.string.action_delete)
    val actionsCd = stringResource(R.string.workspace_detail_chat_actions_cd)
    val stateLabel = when (mark) {
        AidenWorkspaceChatRowMark.WORKING -> stringResource(R.string.workspace_detail_working)
        AidenWorkspaceChatRowMark.NEEDS_YOU -> stringResource(R.string.workspace_detail_needs_you)
        AidenWorkspaceChatRowMark.TIME -> null
    }
    val shape = aidenGroupItemShape(index, count)

    Box(modifier = Modifier.fillMaxWidth()) {
        Surface(
            shape = shape,
            color = palette.raised,
            modifier = Modifier
                .fillMaxWidth()
                .tactilePress(interaction, targetScale = 0.985f)
                .clip(shape)
                .combinedClickable(
                    interactionSource = interaction,
                    indication = ripple(),
                    role = Role.Button,
                    onClick = {
                        haptics.selection()
                        onOpen()
                    },
                    onLongClickLabel = actionsCd,
                    onLongClick = {
                        if (canMutate) {
                            haptics.selection()
                            menuOpen = true
                        }
                    }
                )
                .semantics {
                    if (stateLabel != null) stateDescription = stateLabel
                    if (canMutate) {
                        customActions = listOf(
                            CustomAccessibilityAction(renameLabel) { onRename(); true },
                            CustomAccessibilityAction(deleteLabel) { onDelete(); true }
                        )
                    }
                }
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 56.dp)
                    .padding(start = 14.dp, end = 6.dp, top = 10.dp, bottom = 10.dp)
            ) {
                Icon(
                    imageVector = if (chat.forkedFrom != null) {
                        Icons.AutoMirrored.Filled.CallSplit
                    } else {
                        Icons.AutoMirrored.Outlined.Chat
                    },
                    contentDescription = null,
                    tint = palette.secondary,
                    modifier = Modifier.size(20.dp)
                )
                Text(
                    text = chat.title.ifBlank { stringResource(R.string.workspace_new_chat) },
                    style = MaterialTheme.typography.bodyLarge,
                    fontWeight = FontWeight.Medium,
                    color = palette.foreground,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f)
                )
                when (mark) {
                    AidenWorkspaceChatRowMark.WORKING -> {
                        AidenWorkingIndicator(color = palette.accent, size = 16.dp)
                    }
                    AidenWorkspaceChatRowMark.NEEDS_YOU -> {
                        Text(
                            text = stringResource(R.string.workspace_detail_needs_you),
                            style = MaterialTheme.typography.labelMedium,
                            fontWeight = FontWeight.SemiBold,
                            color = palette.warningText,
                            modifier = Modifier
                                .background(palette.warning.copy(alpha = 0.14f), RoundedCornerShape(50))
                                .padding(horizontal = 8.dp, vertical = 3.dp)
                        )
                    }
                    AidenWorkspaceChatRowMark.TIME -> {
                        Text(
                            text = AidenInboxDuration.text(chat.updatedAt, now),
                            style = MaterialTheme.typography.labelMedium,
                            color = palette.secondary,
                            maxLines = 1
                        )
                    }
                }
                Box {
                    IconButton(
                        onClick = { menuOpen = true },
                        enabled = canMutate
                    ) {
                        Icon(
                            Icons.Default.MoreVert,
                            contentDescription = actionsCd,
                            tint = if (canMutate) palette.secondary else palette.secondary.copy(alpha = 0.4f),
                            modifier = Modifier.size(18.dp)
                        )
                    }
                    DropdownMenu(
                        expanded = menuOpen,
                        onDismissRequest = { menuOpen = false },
                        containerColor = palette.raised
                    ) {
                        DropdownMenuItem(
                            text = { Text(renameLabel) },
                            leadingIcon = { Icon(Icons.Default.Edit, contentDescription = null) },
                            onClick = {
                                menuOpen = false
                                onRename()
                            },
                            modifier = Modifier.heightIn(min = 48.dp)
                        )
                        HorizontalDivider(color = palette.secondary.copy(alpha = 0.14f))
                        DropdownMenuItem(
                            text = { Text(deleteLabel, color = palette.dangerText) },
                            leadingIcon = { Icon(Icons.Default.Delete, contentDescription = null, tint = palette.danger) },
                            onClick = {
                                menuOpen = false
                                onDelete()
                            },
                            modifier = Modifier.heightIn(min = 48.dp)
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun rememberDetailNow(): Instant {
    var now by remember { mutableStateOf(Instant.now()) }
    LaunchedEffect(Unit) {
        while (true) {
            delay(30_000)
            now = Instant.now()
        }
    }
    return now
}
