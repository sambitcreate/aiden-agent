package sbtbiswas.AidenOnTheGo.features.shell

import androidx.annotation.StringRes
import androidx.compose.animation.animateColorAsState
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.CallSplit
import androidx.compose.material.icons.automirrored.outlined.Article
import androidx.compose.material.icons.filled.Menu
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material.icons.outlined.Archive
import androidx.compose.material.icons.outlined.Build
import androidx.compose.material.icons.outlined.CreateNewFolder
import androidx.compose.material.icons.outlined.DeleteForever
import androidx.compose.material.icons.outlined.Edit
import androidx.compose.material.icons.outlined.FolderOpen
import androidx.compose.material.icons.outlined.PushPin
import androidx.compose.material.icons.outlined.RemoveCircleOutline
import androidx.compose.material.icons.outlined.Unarchive
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.models.AidenChatSummary
import sbtbiswas.AidenOnTheGo.models.AidenNoWorkspace
import sbtbiswas.AidenOnTheGo.models.AidenWorkspace
import sbtbiswas.AidenOnTheGo.ui.theme.AidenEmptyState
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenPrimaryButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonList
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReadableWidth
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress
import java.util.Locale

/** Extra display facts a workspace may carry beyond the wire's git summary. */
data class AidenUnifiedWorkspaceExtra(
    val folderPath: String? = null,
    val ahead: Int = 0,
    val behind: Int = 0,
    val chatCount: Int? = null
)

/** One paired computer's workspaces and local archive state. */
data class AidenUnifiedWorkspacesMachine(
    val label: AidenMachineLabel,
    val deviceId: String = "",
    val status: AidenMachineStatus = AidenMachineStatus.ONLINE,
    val workspaces: List<AidenWorkspace> = emptyList(),
    val chats: List<AidenChatSummary> = emptyList(),
    val archivedWorkspaceIds: Set<String> = emptySet(),
    val extras: Map<String, AidenUnifiedWorkspaceExtra> = emptyMap()
)

enum class AidenWorkspacesScope(@param:StringRes val titleRes: Int) {
    ACTIVE(R.string.workspaces_scope_active),
    ARCHIVED(R.string.workspaces_scope_archived)
}

/** Branch, dirty indicator, and ahead/behind counts for a workspace row. */
data class AidenWorkspaceGitBadges(
    val branch: String? = null,
    val changes: Int = 0,
    val dirty: Boolean = false,
    val ahead: Int = 0,
    val behind: Int = 0
) {
    val aheadLabel: String? get() = if (ahead > 0) "+$ahead" else null
    val behindLabel: String? get() = if (behind > 0) "-$behind" else null
}

data class AidenUnifiedWorkspaceRow(
    val id: AidenHostObjectId,
    val workspace: AidenWorkspace,
    val machineName: String,
    val folderPath: String?,
    val repositoryName: String?,
    val chatCount: Int,
    val badges: AidenWorkspaceGitBadges
)

data class AidenUnifiedWorkspacesSection(
    val instanceId: String,
    val label: AidenMachineLabel,
    val status: AidenMachineStatus,
    val rows: List<AidenUnifiedWorkspaceRow>
)

data class AidenUnifiedWorkspacesProjection(
    val sections: List<AidenUnifiedWorkspacesSection>,
    val machines: List<AidenMachineLabel>,
    val offlineIds: Set<String>,
    val showsMachineChrome: Boolean,
    val isEmpty: Boolean,
    val archivedCount: Int
) {
    companion object {
        fun make(
            machines: List<AidenUnifiedWorkspacesMachine>,
            filter: AidenUnifiedMachineFilter = AidenUnifiedMachineFilter.All,
            scope: AidenWorkspacesScope = AidenWorkspacesScope.ACTIVE,
            query: String = ""
        ): AidenUnifiedWorkspacesProjection {
            val uniqueMachines = machines.distinctBy { it.label.instanceId }
            val labels = uniqueMachines.filter { it.status != AidenMachineStatus.REVOKED }.map { it.label }
            val offlineIds = uniqueMachines
                .filter { it.status != AidenMachineStatus.ONLINE }
                .mapTo(mutableSetOf()) { it.label.instanceId }
            val normalizedQuery = query.trim()
            val archivedCount = uniqueMachines.sumOf { machine ->
                AidenNoWorkspace.choices(machine.workspaces).count { it.id in machine.archivedWorkspaceIds }
            }
            val sections = mutableListOf<AidenUnifiedWorkspacesSection>()
            for (machine in uniqueMachines) {
                if (!filter.matches(machine.label.instanceId)) continue
                val instanceId = machine.label.instanceId
                val rows = AidenNoWorkspace.choices(machine.workspaces)
                    .asSequence()
                    .filter { workspace ->
                        val archived = workspace.id in machine.archivedWorkspaceIds
                        archived == (scope == AidenWorkspacesScope.ARCHIVED)
                    }
                    .filter { workspace ->
                        normalizedQuery.isEmpty() ||
                            workspace.name.contains(normalizedQuery, ignoreCase = true) ||
                            workspace.repositoryName?.contains(normalizedQuery, ignoreCase = true) == true ||
                            workspace.git?.branch?.contains(normalizedQuery, ignoreCase = true) == true ||
                            workspace.branchName?.contains(normalizedQuery, ignoreCase = true) == true ||
                            machine.extras[workspace.id]?.folderPath?.contains(normalizedQuery, ignoreCase = true) == true
                    }
                    .sortedWith(
                        compareBy<AidenWorkspace> { it.name.lowercase(Locale.ROOT) }
                            .thenBy { it.id }
                    )
                    .map { workspace ->
                        val extra = machine.extras[workspace.id]
                        val branch = workspace.git?.branch?.trim()?.takeIf { it.isNotEmpty() }
                            ?: workspace.branchName?.trim()?.takeIf { it.isNotEmpty() }
                        val changes = workspace.git?.uncommitted ?: 0
                        val chatCount = extra?.chatCount
                            ?: machine.chats.count { it.workspaceId == workspace.id }
                        AidenUnifiedWorkspaceRow(
                            id = AidenHostObjectId(machine.label.instanceId, machine.deviceId, workspace.id),
                            workspace = workspace,
                            machineName = machine.label.name,
                            folderPath = extra?.folderPath?.trim()?.takeIf { it.isNotEmpty() },
                            repositoryName = workspace.repositoryName?.trim()?.takeIf { it.isNotEmpty() },
                            chatCount = chatCount,
                            badges = AidenWorkspaceGitBadges(
                                branch = branch,
                                changes = changes.coerceAtLeast(0),
                                dirty = changes > 0,
                                ahead = (extra?.ahead ?: 0).coerceAtLeast(0),
                                behind = (extra?.behind ?: 0).coerceAtLeast(0)
                            )
                        )
                    }
                    .toList()
                val keep = filter is AidenUnifiedMachineFilter.Machine || rows.isNotEmpty()
                if (!keep) continue
                sections += AidenUnifiedWorkspacesSection(
                    instanceId = instanceId,
                    label = machine.label,
                    status = machine.status,
                    rows = rows
                )
            }
            return AidenUnifiedWorkspacesProjection(
                sections = sections,
                machines = labels,
                offlineIds = offlineIds,
                showsMachineChrome = labels.size >= 2,
                isEmpty = sections.all { it.rows.isEmpty() },
                archivedCount = archivedCount
            )
        }
    }
}



/** Destructive menu action permitted on a workspace row. */
enum class AidenWorkspaceRowDestructiveAction {
    NONE,
    DELETE_MANAGED_WORKTREE,
    REMOVE_WORKSPACE
}

/**
 * Whether the Workspaces tab `+` button opens the create menu (`New Workspace`,
 * `New Managed Scratch`, `Add Folder`) instead of invoking [onNewWorktree] directly.
 */
fun aidenWorkspacesUsesAddMenu(
    onNewWorkspace: Any?,
    onNewManagedScratch: Any?,
    onAddFolder: Any?
): Boolean = onNewWorkspace != null || onNewManagedScratch != null || onAddFolder != null

/**
 * Resolves the destructive action for a workspace row. A managed worktree must never
 * offer "Remove from Aiden Agent" — only "Delete Managed Worktree" when supported.
 */
fun aidenWorkspaceRowDestructiveAction(
    workspace: AidenWorkspace,
    hasRemoveCallback: Boolean,
    hasDeleteWorktreeCallback: Boolean
): AidenWorkspaceRowDestructiveAction = when {
    workspace.isManagedWorktree -> {
        if (hasDeleteWorktreeCallback) AidenWorkspaceRowDestructiveAction.DELETE_MANAGED_WORKTREE
        else AidenWorkspaceRowDestructiveAction.NONE
    }
    hasRemoveCallback -> AidenWorkspaceRowDestructiveAction.REMOVE_WORKSPACE
    else -> AidenWorkspaceRowDestructiveAction.NONE
}

/**
 * Formats the single calm subtitle line for a compact workspace row:
 * `"feature/mobile · 2 changes"`, `"main"`, or falls back to the folder label.
 */
fun aidenWorkspaceRowSubtitle(
    row: AidenUnifiedWorkspaceRow,
    changesLabel: String?,
    fallbackFolderLabel: String
): String {
    val branch = row.badges.branch?.trim()?.takeIf { it.isNotEmpty() }
    val dirtyText = changesLabel?.takeIf { row.badges.dirty && it.isNotBlank() }
    return when {
        branch != null && dirtyText != null -> "$branch · $dirtyText"
        branch != null -> branch
        dirtyText != null -> dirtyText
        else -> fallbackFolderLabel
    }
}

@Composable
private fun AidenWorkspacesRoundIconButton(
    icon: ImageVector,
    contentDescription: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val ink = if (enabled) palette.foreground else palette.secondary.copy(alpha = 0.4f)
    val border = if (focused) {
        BorderStroke(2.dp, palette.focusRing)
    } else {
        BorderStroke(0.75.dp, palette.foreground.copy(alpha = 0.08f))
    }
    Surface(
        onClick = {
            haptics.selection()
            onClick()
        },
        enabled = enabled,
        shape = CircleShape,
        color = palette.raised,
        contentColor = ink,
        border = border,
        interactionSource = interaction,
        modifier = modifier
            .size(48.dp)
            .tactilePress(interaction, targetScale = 0.92f)
            .semantics {
                role = Role.Button
                this.contentDescription = contentDescription
            }
    ) {
        Box(contentAlignment = Alignment.Center) {
            Icon(
                imageVector = icon,
                contentDescription = null,
                tint = ink,
                modifier = Modifier.size(22.dp)
            )
        }
    }
}

@Composable
private fun AidenWorkspacesScopeToggle(
    selected: AidenWorkspacesScope,
    onSelect: (AidenWorkspacesScope) -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val haptics = LocalAidenHaptics.current
    val activeLabel = stringResource(R.string.workspaces_scope_active)
    val archivedLabel = stringResource(R.string.workspaces_scope_archived)
    Surface(
        shape = RoundedCornerShape(24.dp),
        color = palette.sidebar,
        modifier = modifier.fillMaxWidth()
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .height(IntrinsicSize.Min)
                .padding(4.dp)
                .selectableGroup(),
            horizontalArrangement = Arrangement.spacedBy(2.dp)
        ) {
            AidenWorkspacesScope.entries.forEach { option ->
                val isSelected = option == selected
                val fill by animateColorAsState(
                    targetValue = if (isSelected) palette.raised else Color.Transparent,
                    animationSpec = AidenMotion.nonSpatial(reduceMotion),
                    label = "workspaces_scope_fill"
                )
                val ink by animateColorAsState(
                    targetValue = if (isSelected) palette.foreground else aidenDrawerSecondaryInk(palette),
                    animationSpec = AidenMotion.nonSpatial(reduceMotion),
                    label = "workspaces_scope_ink"
                )
                val interaction = remember { MutableInteractionSource() }
                val focused by interaction.collectIsFocusedAsState()
                val pillBorder = when {
                    focused -> BorderStroke(2.dp, palette.focusRing)
                    isSelected -> BorderStroke(0.75.dp, palette.foreground.copy(alpha = 0.08f))
                    else -> null
                }
                Surface(
                    shape = CircleShape,
                    color = fill,
                    contentColor = ink,
                    border = pillBorder,
                    modifier = Modifier
                        .weight(1f)
                        .fillMaxHeight()
                        .heightIn(min = AidenUi.MinimumTouchTarget)
                        .tactilePress(interaction, targetScale = 0.97f)
                        .clip(CircleShape)
                        .selectable(
                            selected = isSelected,
                            role = Role.Tab,
                            interactionSource = interaction,
                            indication = ripple(),
                            onClick = {
                                if (!isSelected) {
                                    haptics.selection()
                                    onSelect(option)
                                }
                            }
                        )
                        .semantics { this.selected = isSelected }
                ) {
                    Box(
                        modifier = Modifier.padding(horizontal = 12.dp, vertical = 9.dp),
                        contentAlignment = Alignment.Center
                    ) {
                        Text(
                            text = if (option == AidenWorkspacesScope.ACTIVE) activeLabel else archivedLabel,
                            style = MaterialTheme.typography.labelLarge,
                            fontWeight = if (isSelected) FontWeight.SemiBold else FontWeight.Medium,
                            color = ink,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun AidenWorkspacesAddButton(
    enabled: Boolean,
    onNewWorktree: () -> Unit,
    onNewWorkspace: (() -> Unit)?,
    onNewManagedScratch: (() -> Unit)?,
    onAddFolder: (() -> Unit)?
) {
    val palette = AidenTheme.palette
    val usesMenu = aidenWorkspacesUsesAddMenu(onNewWorkspace, onNewManagedScratch, onAddFolder)
    var menuOpen by remember { mutableStateOf(false) }

    Box {
        AidenWorkspacesRoundIconButton(
            icon = Icons.Outlined.Add,
            contentDescription = stringResource(
                if (usesMenu) R.string.workspace_add else R.string.git_new_worktree
            ),
            onClick = {
                if (usesMenu) menuOpen = true else onNewWorktree()
            },
            enabled = enabled
        )
        if (usesMenu) {
            DropdownMenu(
                expanded = menuOpen,
                onDismissRequest = { menuOpen = false },
                containerColor = palette.raised
            ) {
                if (onNewWorkspace != null) {
                    DropdownMenuItem(
                        text = { Text(stringResource(R.string.workspace_menu_new)) },
                        leadingIcon = { Icon(Icons.Outlined.CreateNewFolder, contentDescription = null) },
                        onClick = {
                            menuOpen = false
                            onNewWorkspace()
                        },
                        modifier = Modifier.heightIn(min = 48.dp)
                    )
                }
                if (onNewManagedScratch != null) {
                    DropdownMenuItem(
                        text = { Text(stringResource(R.string.workspace_menu_new_scratch)) },
                        leadingIcon = { Icon(Icons.Outlined.Build, contentDescription = null) },
                        onClick = {
                            menuOpen = false
                            onNewManagedScratch()
                        },
                        modifier = Modifier.heightIn(min = 48.dp)
                    )
                }
                if (onAddFolder != null) {
                    DropdownMenuItem(
                        text = { Text(stringResource(R.string.workspaces_menu_add_folder)) },
                        leadingIcon = { Icon(Icons.Outlined.FolderOpen, contentDescription = null) },
                        onClick = {
                            menuOpen = false
                            onAddFolder()
                        },
                        modifier = Modifier.heightIn(min = 48.dp)
                    )
                }
            }
        }
    }
}

/** The Workspaces tab root: every paired computer's workspaces under one calm list. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenWorkspacesTabScreen(
    machines: List<AidenUnifiedWorkspacesMachine>,
    onOpenWorkspace: (AidenHostObjectId, AidenWorkspace) -> Unit,
    onOpenFiles: (AidenHostObjectId, AidenWorkspace) -> Unit,
    onOpenGit: (AidenHostObjectId, AidenWorkspace) -> Unit,
    onOpenArtifacts: (AidenHostObjectId, AidenWorkspace) -> Unit,
    onNewChat: () -> Unit,
    onNewWorktree: () -> Unit,
    onAddComputer: () -> Unit,
    modifier: Modifier = Modifier,
    onRefresh: () -> Unit = {},
    isRefreshing: Boolean = false,
    isLoading: Boolean = false,
    canNewChat: Boolean = true,
    canNewWorktree: Boolean = true,
    filter: AidenUnifiedMachineFilter = AidenUnifiedMachineFilter.All,
    onFilterChange: ((AidenUnifiedMachineFilter) -> Unit)? = null,
    initialScope: AidenWorkspacesScope = AidenWorkspacesScope.ACTIVE,
    contentWindowInsets: WindowInsets = WindowInsets(0, 0, 0, 0),
    onOpenDrawer: (() -> Unit)? = null,
    showTopBar: Boolean = false,
    bottomContentPadding: Dp = 0.dp,
    onNewWorkspace: (() -> Unit)? = null,
    onNewManagedScratch: (() -> Unit)? = null,
    onAddFolder: (() -> Unit)? = null,
    onRenameWorkspace: ((AidenHostObjectId, AidenWorkspace) -> Unit)? = null,
    onToggleArchiveWorkspace: ((AidenHostObjectId, AidenWorkspace, Boolean) -> Unit)? = null,
    onRemoveWorkspace: ((AidenHostObjectId, AidenWorkspace) -> Unit)? = null,
    onDeleteManagedWorktree: ((AidenHostObjectId, AidenWorkspace) -> Unit)? = null,
    onPinWorkspace: ((AidenHostObjectId, AidenWorkspace) -> Unit)? = null,
    pinnedWorkspaceIds: Set<AidenHostObjectId> = emptySet()
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    var scope by remember { mutableStateOf(initialScope) }
    var localFilter by remember { mutableStateOf(filter) }
    LaunchedEffect(filter) { localFilter = filter }
    val activeFilter = if (onFilterChange != null) filter else localFilter
    val selectFilter: (AidenUnifiedMachineFilter) -> Unit = { next ->
        if (onFilterChange != null) onFilterChange(next) else localFilter = next
    }
    val availableMachineIds = remember(machines) {
        machines.filter { it.status != AidenMachineStatus.REVOKED }.map { it.label.instanceId }
    }
    LaunchedEffect(activeFilter, availableMachineIds) {
        val settled = activeFilter.settled(availableMachineIds)
        if (settled != activeFilter) selectFilter(settled)
    }

    val projection = remember(machines, activeFilter, scope) {
        AidenUnifiedWorkspacesProjection.make(
            machines = machines,
            filter = activeFilter,
            scope = scope
        )
    }
    val savedListName = stringResource(R.string.shell_area_workspaces)
    val worktreeEnabled = canNewWorktree && machines.isNotEmpty()
    val newChatEnabled = canNewChat && machines.isNotEmpty()

    Scaffold(
        modifier = modifier,
        containerColor = palette.canvas,
        contentWindowInsets = contentWindowInsets
    ) { padding ->
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
        ) {
            if (showTopBar) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .statusBarsPadding()
                        .padding(horizontal = 16.dp, vertical = 6.dp)
                ) {
                    if (onOpenDrawer != null) {
                        AidenWorkspacesRoundIconButton(
                            icon = Icons.Default.Menu,
                            contentDescription = stringResource(R.string.shell_v3_open_menu),
                            onClick = onOpenDrawer
                        )
                    }
                    Spacer(Modifier.weight(1f))
                    AidenWorkspacesAddButton(
                        enabled = worktreeEnabled,
                        onNewWorktree = onNewWorktree,
                        onNewWorkspace = onNewWorkspace,
                        onNewManagedScratch = onNewManagedScratch,
                        onAddFolder = onAddFolder
                    )
                    AidenWorkspacesRoundIconButton(
                        icon = Icons.Outlined.Edit,
                        contentDescription = stringResource(R.string.workspace_new_chat),
                        onClick = onNewChat,
                        enabled = newChatEnabled
                    )
                }
            }
            PullToRefreshBox(
                isRefreshing = isRefreshing,
                onRefresh = onRefresh,
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(1f)
            ) {
                LazyColumn(
                    modifier = Modifier
                        .fillMaxSize()
                        .aidenReadableWidth(),
                    contentPadding = PaddingValues(top = 4.dp, bottom = 32.dp + bottomContentPadding),
                    verticalArrangement = Arrangement.spacedBy(10.dp)
                ) {
                    item(key = "workspaces-title") {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 16.dp, vertical = 4.dp)
                        ) {
                            Text(
                                text = stringResource(R.string.shell_area_workspaces),
                                style = MaterialTheme.typography.headlineLarge,
                                fontWeight = FontWeight.Bold,
                                color = palette.foreground,
                                modifier = Modifier
                                    .weight(1f)
                                    .semantics { heading() }
                            )
                            if (!showTopBar) {
                                AidenWorkspacesAddButton(
                                    enabled = worktreeEnabled,
                                    onNewWorktree = onNewWorktree,
                                    onNewWorkspace = onNewWorkspace,
                                    onNewManagedScratch = onNewManagedScratch,
                                    onAddFolder = onAddFolder
                                )
                                AidenWorkspacesRoundIconButton(
                                    icon = Icons.Outlined.Edit,
                                    contentDescription = stringResource(R.string.workspace_new_chat),
                                    onClick = onNewChat,
                                    enabled = newChatEnabled
                                )
                            }
                        }
                    }
                    item(key = "workspaces-scope") {
                        AidenWorkspacesScopeToggle(
                            selected = scope,
                            onSelect = { scope = it },
                            modifier = Modifier.padding(horizontal = 16.dp)
                        )
                    }
                    if (projection.showsMachineChrome) {
                        item(key = "workspaces-machine-strip") {
                            AidenUnifiedMachineStrip(
                                labels = projection.machines,
                                offlineIds = projection.offlineIds,
                                filter = activeFilter,
                                onFilterChange = selectFilter
                            )
                        }
                    }
                    when {
                        isLoading && projection.sections.isEmpty() -> item(key = "loading") {
                            AidenSkeletonList(
                                count = 4,
                                loadingDescription = stringResource(R.string.state_loading)
                            )
                        }
                        machines.isEmpty() -> item(key = "no-computers") {
                            AidenEmptyState(
                                icon = Icons.Outlined.FolderOpen,
                                title = stringResource(R.string.workspaces_no_computers_title),
                                body = stringResource(R.string.workspaces_no_computers_body),
                                action = {
                                    AidenPrimaryButton(
                                        text = stringResource(R.string.machines_add_computer),
                                        onClick = onAddComputer,
                                        leadingIcon = Icons.Outlined.Add
                                    )
                                }
                            )
                        }
                        else -> {
                            projection.sections.forEachIndexed { sectionIndex, section ->
                                if (projection.showsMachineChrome) {
                                    item(key = "header-${section.instanceId}") {
                                        Text(
                                            text = section.label.name,
                                            style = MaterialTheme.typography.titleSmall,
                                            fontWeight = FontWeight.Medium,
                                            color = palette.secondary,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                            modifier = Modifier
                                                .fillMaxWidth()
                                                .padding(
                                                    start = 20.dp,
                                                    end = 20.dp,
                                                    top = if (sectionIndex == 0) 6.dp else 14.dp,
                                                    bottom = 0.dp
                                                )
                                                .semantics { heading() }
                                        )
                                    }
                                }
                                if (section.status != AidenMachineStatus.ONLINE) {
                                    item(key = "status-${section.instanceId}") {
                                        AidenUnifiedMachineSectionStatus(
                                            status = section.status,
                                            savedListName = savedListName
                                        )
                                    }
                                }
                                items(
                                    items = section.rows,
                                    key = { row -> "${row.id.instanceId}|${row.id.deviceId}|${row.id.objectId}" }
                                ) { row ->
                                    AidenWorkspaceCard(
                                        row = row,
                                        isArchived = scope == AidenWorkspacesScope.ARCHIVED,
                                        isPinned = row.id in pinnedWorkspaceIds,
                                        onOpen = { onOpenWorkspace(row.id, row.workspace) },
                                        onFiles = { onOpenFiles(row.id, row.workspace) },
                                        onGit = { onOpenGit(row.id, row.workspace) },
                                        onArtifacts = { onOpenArtifacts(row.id, row.workspace) },
                                        onRename = onRenameWorkspace?.let { cb -> { cb(row.id, row.workspace) } },
                                        onToggleArchive = onToggleArchiveWorkspace?.let { cb ->
                                            { cb(row.id, row.workspace, scope == AidenWorkspacesScope.ARCHIVED) }
                                        },
                                        onRemove = onRemoveWorkspace?.let { cb -> { cb(row.id, row.workspace) } },
                                        onDeleteManagedWorktree = onDeleteManagedWorktree?.let { cb ->
                                            { cb(row.id, row.workspace) }
                                        },
                                        onPin = onPinWorkspace?.let { cb -> { cb(row.id, row.workspace) } },
                                        modifier = Modifier
                                            .padding(horizontal = 16.dp)
                                            .then(if (!reduceMotion) Modifier.animateItem() else Modifier)
                                    )
                                }
                            }
                            if (projection.isEmpty) {
                                item(key = "empty") {
                                    Column(horizontalAlignment = Alignment.CenterHorizontally) {
                                        AidenEmptyState(
                                            icon = Icons.Outlined.FolderOpen,
                                            title = if (scope == AidenWorkspacesScope.ACTIVE) {
                                                stringResource(R.string.workspace_empty_active_title)
                                            } else {
                                                stringResource(R.string.workspace_empty_archived_title)
                                            },
                                            body = if (scope == AidenWorkspacesScope.ACTIVE) {
                                                stringResource(R.string.workspace_empty_active_body)
                                            } else {
                                                stringResource(R.string.workspace_empty_archived_body)
                                            }
                                        )
                                        if (scope == AidenWorkspacesScope.ACTIVE) {
                                            AidenPrimaryButton(
                                                text = stringResource(R.string.workspace_new_chat),
                                                onClick = onNewChat,
                                                leadingIcon = Icons.Outlined.Add
                                            )
                                        }
                                    }
                                }
                            }
                            if (scope == AidenWorkspacesScope.ARCHIVED) {
                                item(key = "archived-footnote") {
                                    Text(
                                        text = stringResource(R.string.workspaces_archived_footnote),
                                        style = MaterialTheme.typography.bodySmall,
                                        color = palette.secondary,
                                        modifier = Modifier.padding(horizontal = 20.dp)
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun AidenWorkspaceCard(
    row: AidenUnifiedWorkspaceRow,
    isArchived: Boolean,
    isPinned: Boolean,
    onOpen: () -> Unit,
    onFiles: () -> Unit,
    onGit: () -> Unit,
    onArtifacts: () -> Unit,
    onRename: (() -> Unit)?,
    onToggleArchive: (() -> Unit)?,
    onRemove: (() -> Unit)?,
    onDeleteManagedWorktree: (() -> Unit)?,
    onPin: (() -> Unit)?,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val resources = LocalResources.current
    var menuOpen by remember { mutableStateOf(false) }
    val workspace = row.workspace
    val fallbackFolderLabel = row.folderPath
        ?: row.repositoryName
        ?: when {
            workspace.isManagedWorktree -> stringResource(R.string.workspaces_folder_managed)
            workspace.hasFolder -> stringResource(R.string.workspaces_folder_workspace)
            else -> stringResource(R.string.workspaces_folder_none)
        }
    val badges = row.badges
    val changesLabel = if (badges.dirty) {
        pluralStringResource(R.plurals.workspaces_changes, badges.changes, badges.changes)
    } else {
        null
    }
    val subtitle = aidenWorkspaceRowSubtitle(
        row = row,
        changesLabel = changesLabel,
        fallbackFolderLabel = fallbackFolderLabel
    )
    val chatCountLabel = if (row.chatCount == 0) {
        stringResource(R.string.workspaces_no_chats)
    } else {
        pluralStringResource(R.plurals.workspaces_chat_count, row.chatCount, row.chatCount)
    }
    val dirtyCd = changesLabel?.let { resources.getString(R.string.workspaces_dirty_cd, it) }
    val locationCd = badges.branch?.trim()?.takeIf { it.isNotEmpty() } ?: fallbackFolderLabel
    val cardDescription = listOfNotNull(
        workspace.name,
        locationCd,
        dirtyCd,
        chatCountLabel
    ).joinToString(", ")

    val filesLabel = stringResource(R.string.workspace_action_files)
    val gitLabel = stringResource(R.string.workspaces_action_git)
    val artifactsLabel = stringResource(R.string.artifacts_title)
    val pinLabel = stringResource(if (isPinned) R.string.workspaces_action_unpin else R.string.workspaces_action_pin)
    val renameLabel = stringResource(R.string.action_rename)
    val archiveLabel = stringResource(
        if (isArchived) R.string.workspace_menu_unarchive else R.string.workspace_menu_archive
    )
    val deleteWorktreeLabel = stringResource(R.string.workspace_menu_delete_worktree)
    val removeLabel = stringResource(R.string.workspace_menu_remove)
    val actionsMenuLabel = stringResource(R.string.workspace_actions_menu_cd)
    val destructiveAction = aidenWorkspaceRowDestructiveAction(
        workspace = workspace,
        hasRemoveCallback = onRemove != null,
        hasDeleteWorktreeCallback = onDeleteManagedWorktree != null
    )
    val accessibilityActions = buildList {
        if (!isArchived && onPin != null) {
            add(CustomAccessibilityAction(pinLabel) { onPin(); true })
        }
        if (onRename != null) {
            add(CustomAccessibilityAction(renameLabel) { onRename(); true })
        }
        if (onToggleArchive != null) {
            add(CustomAccessibilityAction(archiveLabel) { onToggleArchive(); true })
        }
        if (workspace.hasFolder) {
            add(CustomAccessibilityAction(filesLabel) { onFiles(); true })
            add(CustomAccessibilityAction(gitLabel) { onGit(); true })
        }
        add(CustomAccessibilityAction(artifactsLabel) { onArtifacts(); true })
        when (destructiveAction) {
            AidenWorkspaceRowDestructiveAction.DELETE_MANAGED_WORKTREE -> {
                onDeleteManagedWorktree?.let { cb ->
                    add(CustomAccessibilityAction(deleteWorktreeLabel) { cb(); true })
                }
            }
            AidenWorkspaceRowDestructiveAction.REMOVE_WORKSPACE -> {
                onRemove?.let { cb ->
                    add(CustomAccessibilityAction(removeLabel) { cb(); true })
                }
            }
            AidenWorkspaceRowDestructiveAction.NONE -> Unit
        }
    }
    val folderIcon = if (workspace.isManagedWorktree) Icons.Outlined.Build else Icons.Outlined.FolderOpen
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val cardShape = RoundedCornerShape(16.dp)
    val cardBorder = when {
        focused -> BorderStroke(2.dp, palette.focusRing)
        palette.raised == palette.canvas -> BorderStroke(0.75.dp, palette.foreground.copy(alpha = 0.08f))
        else -> null
    }

    Box(modifier = modifier.fillMaxWidth()) {
        Surface(
            shape = cardShape,
            color = palette.raised,
            border = cardBorder,
            modifier = Modifier
                .fillMaxWidth()
                .tactilePress(interaction, targetScale = 0.985f)
                .clip(cardShape)
                .combinedClickable(
                    interactionSource = interaction,
                    indication = ripple(),
                    role = Role.Button,
                    onClick = {
                        haptics.selection()
                        onOpen()
                    },
                    onLongClickLabel = actionsMenuLabel,
                    onLongClick = {
                        haptics.selection()
                        menuOpen = true
                    }
                )
                .semantics {
                    contentDescription = cardDescription
                    customActions = accessibilityActions
                }
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 68.dp)
                    .clearAndSetSemantics { }
                    .padding(horizontal = 16.dp, vertical = 14.dp)
            ) {
                Icon(
                    imageVector = folderIcon,
                    contentDescription = null,
                    tint = if (workspace.hasFolder) palette.secondary else palette.secondary.copy(alpha = 0.55f),
                    modifier = Modifier.size(22.dp)
                )
                Column(
                    modifier = Modifier.weight(1f),
                    verticalArrangement = Arrangement.spacedBy(2.dp)
                ) {
                    Text(
                        text = workspace.name,
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                        color = palette.foreground,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                    Text(
                        text = subtitle,
                        style = MaterialTheme.typography.bodyMedium,
                        color = palette.secondary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }
            }
        }
        DropdownMenu(
            expanded = menuOpen,
            onDismissRequest = { menuOpen = false },
            containerColor = palette.raised
        ) {
            if (!isArchived && onPin != null) {
                DropdownMenuItem(
                    text = { Text(pinLabel) },
                    leadingIcon = { Icon(Icons.Outlined.PushPin, contentDescription = null) },
                    onClick = {
                        menuOpen = false
                        onPin()
                    },
                    modifier = Modifier.heightIn(min = 48.dp)
                )
            }
            if (onRename != null) {
                DropdownMenuItem(
                    text = { Text(renameLabel) },
                    leadingIcon = { Icon(Icons.Outlined.Edit, contentDescription = null) },
                    onClick = {
                        menuOpen = false
                        onRename()
                    },
                    modifier = Modifier.heightIn(min = 48.dp)
                )
            }
            if (onToggleArchive != null) {
                DropdownMenuItem(
                    text = { Text(archiveLabel) },
                    leadingIcon = {
                        Icon(
                            if (isArchived) Icons.Outlined.Unarchive else Icons.Outlined.Archive,
                            contentDescription = null
                        )
                    },
                    onClick = {
                        menuOpen = false
                        onToggleArchive()
                    },
                    modifier = Modifier.heightIn(min = 48.dp)
                )
            }
            if ((!isArchived && onPin != null) || onRename != null || onToggleArchive != null) {
                HorizontalDivider(color = palette.secondary.copy(alpha = 0.14f))
            }
            DropdownMenuItem(
                text = { Text(filesLabel) },
                leadingIcon = { Icon(Icons.Outlined.FolderOpen, contentDescription = null) },
                enabled = workspace.hasFolder,
                onClick = {
                    menuOpen = false
                    onFiles()
                },
                modifier = Modifier.heightIn(min = 48.dp)
            )
            DropdownMenuItem(
                text = { Text(gitLabel) },
                leadingIcon = { Icon(Icons.AutoMirrored.Filled.CallSplit, contentDescription = null) },
                enabled = workspace.hasFolder,
                onClick = {
                    menuOpen = false
                    onGit()
                },
                modifier = Modifier.heightIn(min = 48.dp)
            )
            DropdownMenuItem(
                text = { Text(artifactsLabel) },
                leadingIcon = { Icon(Icons.AutoMirrored.Outlined.Article, contentDescription = null) },
                onClick = {
                    menuOpen = false
                    onArtifacts()
                },
                modifier = Modifier.heightIn(min = 48.dp)
            )
            when (destructiveAction) {
                AidenWorkspaceRowDestructiveAction.DELETE_MANAGED_WORKTREE -> {
                    HorizontalDivider(color = palette.secondary.copy(alpha = 0.14f))
                    DropdownMenuItem(
                        text = { Text(deleteWorktreeLabel, color = palette.dangerText) },
                        leadingIcon = { Icon(Icons.Outlined.DeleteForever, contentDescription = null, tint = palette.danger) },
                        onClick = {
                            menuOpen = false
                            onDeleteManagedWorktree?.invoke()
                        },
                        modifier = Modifier.heightIn(min = 48.dp)
                    )
                }
                AidenWorkspaceRowDestructiveAction.REMOVE_WORKSPACE -> {
                    HorizontalDivider(color = palette.secondary.copy(alpha = 0.14f))
                    DropdownMenuItem(
                        text = { Text(removeLabel, color = palette.dangerText) },
                        leadingIcon = { Icon(Icons.Outlined.RemoveCircleOutline, contentDescription = null, tint = palette.danger) },
                        onClick = {
                            menuOpen = false
                            onRemove?.invoke()
                        },
                        modifier = Modifier.heightIn(min = 48.dp)
                    )
                }
                AidenWorkspaceRowDestructiveAction.NONE -> Unit
            }
        }
    }
}
