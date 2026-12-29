package sbtbiswas.AidenOnTheGo.features.shell

import androidx.annotation.StringRes
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.CallSplit
import androidx.compose.material.icons.automirrored.outlined.Article
import androidx.compose.material.icons.filled.AccountTree
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material.icons.outlined.Build
import androidx.compose.material.icons.outlined.FolderOpen
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.models.AidenChatSummary
import sbtbiswas.AidenOnTheGo.models.AidenNoWorkspace
import sbtbiswas.AidenOnTheGo.models.AidenWorkspace
import sbtbiswas.AidenOnTheGo.ui.theme.AidenEmptyState
import sbtbiswas.AidenOnTheGo.ui.theme.AidenPrimaryButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSegmentedPillRow
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonList
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReadableWidth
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



/** The Workspaces tab root: every paired computer's workspaces under one list. */
@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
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
    contentWindowInsets: WindowInsets = WindowInsets(0, 0, 0, 0)
) {
    val palette = AidenTheme.palette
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
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .aidenReadableWidth()
                    .padding(top = 8.dp, bottom = 6.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp)
            ) {
                Text(
                    text = stringResource(R.string.shell_area_workspaces),
                    style = MaterialTheme.typography.headlineSmall,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.foreground,
                    modifier = Modifier.padding(horizontal = 16.dp)
                )
                val activeScopeLabel = stringResource(R.string.workspaces_scope_active)
                val archivedScopeLabel = stringResource(R.string.workspaces_scope_archived)
                AidenSegmentedPillRow(
                    options = AidenWorkspacesScope.entries,
                    selected = scope,
                    onSelect = { scope = it },
                    label = { if (it == AidenWorkspacesScope.ACTIVE) activeScopeLabel else archivedScopeLabel },
                    modifier = Modifier.padding(horizontal = 16.dp)
                )
                Row(
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 16.dp)
                ) {
                    AidenShellPrimaryAction(
                        text = stringResource(R.string.workspace_new_chat),
                        icon = Icons.Outlined.Add,
                        onClick = onNewChat,
                        enabled = canNewChat && machines.isNotEmpty(),
                        modifier = Modifier.weight(1f)
                    )
                    AidenShellTonalAction(
                        text = stringResource(R.string.git_new_worktree),
                        icon = Icons.Filled.AccountTree,
                        onClick = onNewWorktree,
                        enabled = canNewWorktree && machines.isNotEmpty(),
                        modifier = Modifier.weight(1f)
                    )
                }
                if (projection.showsMachineChrome) {
                    AidenUnifiedMachineStrip(
                        labels = projection.machines,
                        offlineIds = projection.offlineIds,
                        filter = activeFilter,
                        onFilterChange = selectFilter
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
                    contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 8.dp, bottom = 32.dp),
                    verticalArrangement = Arrangement.spacedBy(10.dp)
                ) {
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
                                        AidenUnifiedMachineSectionHeader(
                                            label = section.label,
                                            status = section.status,
                                            modifier = Modifier.padding(top = if (sectionIndex == 0) 6.dp else 14.dp)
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
                                        onOpen = { onOpenWorkspace(row.id, row.workspace) },
                                        onFiles = { onOpenFiles(row.id, row.workspace) },
                                        onGit = { onOpenGit(row.id, row.workspace) },
                                        onArtifacts = { onOpenArtifacts(row.id, row.workspace) }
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
                                        modifier = Modifier.padding(horizontal = 4.dp)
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

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun AidenWorkspaceCard(
    row: AidenUnifiedWorkspaceRow,
    onOpen: () -> Unit,
    onFiles: () -> Unit,
    onGit: () -> Unit,
    onArtifacts: () -> Unit
) {
    val palette = AidenTheme.palette
    val resources = LocalResources.current
    val workspace = row.workspace
    val folderSubtitle = row.folderPath
        ?: row.repositoryName
        ?: when {
            workspace.isManagedWorktree -> stringResource(R.string.workspaces_folder_managed)
            workspace.hasFolder -> stringResource(R.string.workspaces_folder_workspace)
            else -> stringResource(R.string.workspaces_folder_none)
        }
    val badges = row.badges
    val chatCount = row.chatCount
    val changesLabel = pluralStringResource(
        R.plurals.workspaces_changes,
        badges.changes,
        badges.changes
    )
    val chatCountLabel = if (chatCount == 0) {
        stringResource(R.string.workspaces_no_chats)
    } else {
        pluralStringResource(R.plurals.workspaces_chat_count, chatCount, chatCount)
    }
    val folderIcon = when {
        workspace.isManagedWorktree -> Icons.Outlined.Build
        else -> Icons.Outlined.FolderOpen
    }

    Surface(
        shape = MaterialTheme.shapes.large,
        color = palette.raised,
        modifier = Modifier.fillMaxWidth()
    ) {
        Column(modifier = Modifier.fillMaxWidth()) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .clickable(role = Role.Button, onClick = onOpen)
                    .semantics(mergeDescendants = true) {
                        contentDescription = "${workspace.name}, $folderSubtitle"
                    }
                    .padding(horizontal = 16.dp, vertical = 14.dp)
            ) {
                Icon(
                    imageVector = folderIcon,
                    contentDescription = null,
                    tint = if (workspace.hasFolder) palette.secondary else palette.secondary.copy(alpha = 0.55f),
                    modifier = Modifier.size(24.dp)
                )
                Column(
                    modifier = Modifier
                        .weight(1f)
                        .clearAndSetSemantics { },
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
                        text = folderSubtitle,
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.secondary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }
            }
            Column(
                modifier = Modifier.padding(start = 16.dp, end = 16.dp, bottom = 14.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp)
            ) {
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp)
                ) {
                    badges.branch?.let { branch ->
                        AidenWorkspaceBadge(
                            text = branch,
                            icon = Icons.AutoMirrored.Filled.CallSplit,
                            textColor = palette.foreground,
                            fillColor = MaterialTheme.colorScheme.surfaceContainerHigh,
                            maxWidth = 200.dp
                        )
                    }
                    if (badges.dirty) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(5.dp),
                            modifier = Modifier.semantics {
                                contentDescription = resources.getString(
                                    R.string.workspaces_dirty_cd,
                                    changesLabel
                                )
                            }
                        ) {
                            Box(
                                modifier = Modifier
                                    .size(8.dp)
                                    .background(palette.warning, CircleShape)
                            )
                            Text(
                                text = changesLabel,
                                style = MaterialTheme.typography.labelMedium,
                                color = palette.warningText,
                                maxLines = 1
                            )
                        }
                    }
                    badges.aheadLabel?.let { ahead ->
                        AidenWorkspaceBadge(
                            text = ahead,
                            textColor = palette.successText,
                            fillColor = palette.success.copy(alpha = 0.12f)
                        )
                    }
                    badges.behindLabel?.let { behind ->
                        AidenWorkspaceBadge(
                            text = behind,
                            textColor = palette.warningText,
                            fillColor = palette.warning.copy(alpha = 0.12f)
                        )
                    }
                    Text(
                        text = chatCountLabel,
                        style = MaterialTheme.typography.labelMedium,
                        color = palette.secondary,
                        maxLines = 1
                    )
                }
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    AidenWorkspaceActionPill(
                        label = stringResource(R.string.workspace_action_files),
                        icon = Icons.Outlined.FolderOpen,
                        enabled = workspace.hasFolder,
                        onClick = onFiles
                    )
                    AidenWorkspaceActionPill(
                        label = stringResource(R.string.workspaces_action_git),
                        icon = Icons.AutoMirrored.Filled.CallSplit,
                        enabled = workspace.hasFolder,
                        onClick = onGit
                    )
                    AidenWorkspaceActionPill(
                        label = stringResource(R.string.artifacts_title),
                        icon = Icons.AutoMirrored.Outlined.Article,
                        enabled = true,
                        onClick = onArtifacts
                    )
                }
            }
        }
    }
}

@Composable
private fun AidenWorkspaceBadge(
    text: String,
    textColor: Color,
    fillColor: Color,
    modifier: Modifier = Modifier,
    icon: ImageVector? = null,
    maxWidth: androidx.compose.ui.unit.Dp? = null
) {
    Surface(
        shape = CircleShape,
        color = fillColor,
        modifier = modifier
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(4.dp),
            modifier = Modifier
                .then(if (maxWidth != null) Modifier.widthIn(max = maxWidth) else Modifier)
                .padding(horizontal = 9.dp, vertical = 4.dp)
        ) {
            if (icon != null) {
                Icon(
                    imageVector = icon,
                    contentDescription = null,
                    tint = textColor,
                    modifier = Modifier.size(13.dp)
                )
            }
            Text(
                text = text,
                style = MaterialTheme.typography.labelSmall,
                fontWeight = FontWeight.SemiBold,
                color = textColor,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
        }
    }
}

@Composable
private fun AidenWorkspaceActionPill(
    label: String,
    icon: ImageVector,
    enabled: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val ink = if (enabled) palette.foreground else palette.secondary.copy(alpha = 0.45f)
    Surface(
        onClick = onClick,
        enabled = enabled,
        shape = CircleShape,
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        contentColor = ink,
        modifier = modifier
            .heightIn(min = 48.dp)
            .semantics { role = Role.Button }
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp)
        ) {
            Icon(
                imageVector = icon,
                contentDescription = null,
                tint = ink,
                modifier = Modifier.size(18.dp)
            )
            Text(
                text = label,
                style = MaterialTheme.typography.labelLarge,
                color = ink,
                maxLines = 1
            )
        }
    }
}
