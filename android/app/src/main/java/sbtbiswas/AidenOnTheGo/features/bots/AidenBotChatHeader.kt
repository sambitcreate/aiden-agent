package sbtbiswas.AidenOnTheGo.features.bots

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.InsertDriveFile
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Folder
import androidx.compose.material.icons.filled.MoreHoriz
import androidx.compose.material.icons.filled.Person
import androidx.compose.material.icons.filled.SdStorage
import androidx.compose.material.icons.filled.Stop
import androidx.compose.material.icons.filled.Tune
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceEntryPill
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.navigation.LocalAidenShowsUpNavigation
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarView
import sbtbiswas.AidenOnTheGo.models.AidenBotLastTurnEnd
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionEntry
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionState
import sbtbiswas.AidenOnTheGo.models.AidenBotSummary
import sbtbiswas.AidenOnTheGo.models.AidenWorkspaceFileDocument
import sbtbiswas.AidenOnTheGo.models.AidenWorkspaceFileEntry
import sbtbiswas.AidenOnTheGo.models.AidenWorkspaceFileIndex
import sbtbiswas.AidenOnTheGo.models.AidenWorkspaceFileKind
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonBlock
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import java.time.Duration
import java.time.Instant
import java.util.Locale

/** Composer placeholder for a Bot chat. */
fun aidenBotChatPlaceholder(
    name: String?,
    unnamed: String = "Message your Bot",
    namedFormat: String = "Message %1\$s",
    locale: Locale = Locale.getDefault()
): String {
    val trimmed = name?.trim()?.takeIf { it.isNotEmpty() }
    return if (trimmed == null) unnamed else String.format(locale, namedFormat, trimmed)
}

/** The composer placeholder resolved from resources for a Bot chat. */
@Composable
fun aidenBotChatPlaceholderText(name: String?): String {
    val trimmed = name?.trim()?.takeIf { it.isNotEmpty() }
    return if (trimmed == null) {
        stringResource(R.string.bot_chat_placeholder_unnamed)
    } else {
        stringResource(R.string.bot_chat_placeholder_named, trimmed)
    }
}

object AidenBotChatHeaderTags {
    const val PILL = "bot_chat_header_pill"
}

/** What the Bot chat header shows for a Bot: the known name, avatar and list recency, if any. */
data class AidenBotChatIdentity(
    val botId: String,
    val name: String,
    val avatar: AidenBotAvatarView?,
    val summary: AidenBotSummary? = null
)

/** Looks a Bot up in the saved snapshot so the header renders before the Mac answers. */
@Composable
fun rememberAidenBotChatIdentity(coordinator: AidenRemoteCoordinator, botId: String, fallbackName: String): AidenBotChatIdentity {
    val list by coordinator.botCache.botList.collectAsStateWithLifecycle()
    val details by coordinator.botCache.botDetails.collectAsStateWithLifecycle()
    val defaultName = stringResource(R.string.bot_chat_default_name)
    val summary = list?.bots?.firstOrNull { it.id == botId }
    val detail = details[botId]
    return AidenBotChatIdentity(
        botId = botId,
        name = detail?.name ?: summary?.name ?: fallbackName.ifBlank { defaultName },
        avatar = detail?.avatar ?: summary?.avatar,
        summary = summary ?: detail?.let { aidenBotSummaryFromDetail(it) }
    )
}

/** The Bot chat header's status chip, derived from the session and the list's revision 71 recency. */
fun aidenBotChatStatus(
    summary: AidenBotSummary?,
    ui: AidenBotSessionUiState?,
    now: Instant = Instant.now()
): AidenBotTileStatus? {
    if (ui == null) return summary?.let { AidenBotHomeRow(it, null).tileStatus(now) }
    if (ui.isPaused) return AidenBotTileStatus.PAUSED
    if (ui.needsModel) return AidenBotTileStatus.NEEDS_YOU
    val session = ui.session
    if (session != null && (
            session.question != null || session.approval != null || session.handoff != null ||
                session.accessRequest != null || ui.openIssues.isNotEmpty()
            )
    ) return AidenBotTileStatus.NEEDS_YOU
    if (ui.isRunning || ui.isAwaitingTurn) return AidenBotTileStatus.WORKING
    if (ui.isInterrupted) return AidenBotTileStatus.IDLE
    if (ui.state == AidenBotSessionState.UNAVAILABLE) return AidenBotTileStatus.IDLE
    if (session?.entries?.lastOrNull() is AidenBotSessionEntry.FailedTurn) return AidenBotTileStatus.FAILED
    if (ui.endedByStop) return AidenBotTileStatus.IDLE
    if (summary?.lastTurnEnd == AidenBotLastTurnEnd.FAILED) return AidenBotTileStatus.FAILED
    if (summary?.lastTurnEnd != null) return AidenBotTileStatus.IDLE
    val lastActive = listOfNotNull(
        summary?.lastActiveAt,
        AidenBotProfileGlance.lastActivity(ui.entries)
    ).maxOrNull() ?: return AidenBotTileStatus.IDLE
    val age = Duration.between(lastActive, now).toMillis()
    return if (age >= -60_000L && age < AIDEN_BOT_DONE_WINDOW_MILLIS) AidenBotTileStatus.DONE else AidenBotTileStatus.IDLE
}

/** The quiet line under the header title: "Done · 12m ago", "Active 4m ago", or the status word. */
fun aidenBotChatStatusSummary(
    status: AidenBotTileStatus?,
    summary: AidenBotSummary?,
    ui: AidenBotSessionUiState?,
    now: Instant = Instant.now(),
    doneWord: String = "Done",
    doneAgoFormat: String = "Done · %1\$s",
    failedWord: String = "Failed",
    workingWord: String = "Working",
    needsYouWord: String = "Needs you",
    pausedWord: String = "Paused",
    activeAgoFormat: String = "Active %1\$s",
    justNow: String = "just now",
    minutesAgoFormat: String = "%1\$dm ago",
    hoursAgoFormat: String = "%1\$dh ago",
    daysAgoFormat: String = "%1\$dd ago"
): String? {
    if (status == null) return null
    val lastActive = listOfNotNull(
        summary?.lastActiveAt,
        ui?.let { AidenBotProfileGlance.lastActivity(it.entries) }
    ).maxOrNull()
    fun ago(): String? = lastActive?.let {
        aidenBotRelativeAgo(it, now, justNow, minutesAgoFormat, hoursAgoFormat, daysAgoFormat)
    }
    fun formatted(format: String, value: String): String = String.format(Locale.getDefault(), format, value)
    return when (status) {
        AidenBotTileStatus.DONE -> ago()?.let { formatted(doneAgoFormat, it) } ?: doneWord
        AidenBotTileStatus.FAILED -> failedWord
        AidenBotTileStatus.WORKING -> workingWord
        AidenBotTileStatus.NEEDS_YOU -> needsYouWord
        AidenBotTileStatus.PAUSED -> pausedWord
        AidenBotTileStatus.IDLE -> ago()?.let { formatted(activeAgoFormat, it) }
    }
}

/**
 * Bot chat top bar: back, a pill with the Bot's avatar and name that opens its Profile,
 * Stop while it is working, and ••• with Profile, Files and (when the Mac allows) Delete.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenBotChatTopBar(
    identity: AidenBotChatIdentity,
    coordinator: AidenRemoteCoordinator?,
    isStreaming: Boolean,
    canStop: Boolean,
    onStop: () -> Unit,
    onBack: () -> Unit,
    onOpenProfile: () -> Unit,
    /** Null hides Files, for chats with no file index (the durable session). */
    onOpenFiles: (() -> Unit)?,
    /** Null hides Memory (a Mac without `bot-memory-v1`). */
    onOpenMemory: (() -> Unit)? = null,
    /** Null hides Advanced (legacy chats). */
    onOpenAdvanced: (() -> Unit)? = null,
    canDelete: Boolean,
    onDelete: () -> Unit,
    /** What the Bot is doing, settled ([rememberAidenBotAvatarState]); null shows the idle sprite. */
    avatarState: AidenBotAvatarState? = null,
    /** Revision 71: Done / Failed / Working / Needs you chip, when known. */
    status: AidenBotTileStatus? = null,
    /** The relative recency line shown under the name, when known. */
    statusSummary: String? = null,
    /** Shows the Live entry pill in the top bar's actions; null hides it. */
    onStartLiveVoice: (() -> Unit)? = null,
    /** Machine name announced by the Live entry pill. */
    liveVoiceMachineName: String? = null
) {
    val palette = AidenTheme.palette
    val showsUp = LocalAidenShowsUpNavigation.current
    var menuOpen by remember { mutableStateOf(false) }
    val openProfileLabel = stringResource(R.string.bot_chat_open_profile_cd, identity.name)
    TopAppBar(
        navigationIcon = {
            if (showsUp) {
                IconButton(onClick = onBack) {
                    Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = stringResource(R.string.action_back), tint = palette.foreground)
                }
            }
        },
        title = {
            Surface(
                onClick = onOpenProfile,
                shape = CircleShape,
                color = MaterialTheme.colorScheme.surfaceContainerHigh,
                modifier = Modifier
                    .testTag(AidenBotChatHeaderTags.PILL)
                    .semantics { contentDescription = openProfileLabel }
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.heightIn(min = AidenUi.MinimumTouchTarget).padding(start = 6.dp, end = 14.dp)
                ) {
                    val avatar = identity.avatar
                    if (avatar != null) {
                        AidenBotCanonicalAvatarView(
                            coordinator = coordinator,
                            botId = identity.botId,
                            avatar = avatar,
                            name = "",
                            size = 28.dp,
                            state = avatarState
                        )
                        Spacer(Modifier.width(8.dp))
                    } else {
                        Spacer(Modifier.width(8.dp))
                    }
                    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Text(
                                text = identity.name,
                                style = MaterialTheme.typography.titleMedium,
                                fontWeight = FontWeight.SemiBold,
                                color = palette.foreground,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.weight(1f, fill = false)
                            )
                            if (status != null && status != AidenBotTileStatus.IDLE) {
                                Spacer(Modifier.width(6.dp))
                                AidenBotStatusChip(status)
                            }
                        }
                        if (!statusSummary.isNullOrBlank()) {
                            Text(
                                text = statusSummary,
                                style = MaterialTheme.typography.labelSmall,
                                color = palette.secondary,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis
                            )
                        }
                    }
                }
            }
        },
        actions = {
            if (onStartLiveVoice != null) {
                AidenLiveVoiceEntryPill(
                    onClick = onStartLiveVoice,
                    machineName = liveVoiceMachineName
                )
            }
            if (isStreaming) {
                IconButton(onClick = onStop, enabled = canStop) {
                    Icon(Icons.Default.Stop, contentDescription = stringResource(R.string.action_stop), tint = palette.danger)
                }
            }
            Box {
                IconButton(onClick = { menuOpen = true }) {
                    Icon(Icons.Default.MoreHoriz, contentDescription = stringResource(R.string.action_more_options), tint = palette.foreground)
                }
                DropdownMenu(expanded = menuOpen, onDismissRequest = { menuOpen = false }, containerColor = palette.raised) {
                    DropdownMenuItem(
                        text = { Text(stringResource(R.string.bot_menu_profile)) },
                        leadingIcon = { Icon(Icons.Default.Person, contentDescription = null) },
                        onClick = {
                            menuOpen = false
                            onOpenProfile()
                        }
                    )
                    if (onOpenFiles != null) {
                        DropdownMenuItem(
                            text = { Text(stringResource(R.string.bot_menu_files)) },
                            leadingIcon = { Icon(Icons.Default.Folder, contentDescription = null) },
                            onClick = {
                                menuOpen = false
                                onOpenFiles()
                            }
                        )
                    }
                    if (onOpenMemory != null) {
                        DropdownMenuItem(
                            text = { Text(stringResource(R.string.bot_menu_memory)) },
                            leadingIcon = { Icon(Icons.Default.SdStorage, contentDescription = null) },
                            onClick = {
                                menuOpen = false
                                onOpenMemory()
                            }
                        )
                    }
                    if (onOpenAdvanced != null) {
                        DropdownMenuItem(
                            text = { Text(stringResource(R.string.bot_menu_advanced)) },
                            leadingIcon = { Icon(Icons.Default.Tune, contentDescription = null) },
                            onClick = {
                                menuOpen = false
                                onOpenAdvanced()
                            }
                        )
                    }
                    if (canDelete) {
                        HorizontalDivider()
                        DropdownMenuItem(
                            text = { Text(stringResource(R.string.action_delete), color = aidenBotErrorTextColor()) },
                            leadingIcon = { Icon(Icons.Default.Delete, contentDescription = null, tint = palette.danger) },
                            onClick = {
                                menuOpen = false
                                onDelete()
                            }
                        )
                    }
                }
            }
        },
        colors = TopAppBarDefaults.topAppBarColors(containerColor = palette.canvas, titleContentColor = palette.foreground)
    )
}

/** Read-only list of the files this Bot's chat has made, with a simple viewer. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenBotFilesSheet(
    chatId: String,
    coordinator: AidenRemoteCoordinator,
    onDismiss: () -> Unit
) {
    val palette = AidenTheme.palette
    val resources = LocalResources.current
    val scope = rememberCoroutineScope()
    val client by coordinator.client.collectAsStateWithLifecycle()
    var index by remember(chatId) { mutableStateOf<AidenWorkspaceFileIndex?>(null) }
    var document by remember(chatId) { mutableStateOf<AidenWorkspaceFileDocument?>(null) }
    var message by remember(chatId) { mutableStateOf<String?>(null) }

    LaunchedEffect(chatId, client) {
        val cl = client ?: run {
            message = resources.getString(R.string.bot_files_connect)
            return@LaunchedEffect
        }
        // The pairing this read belongs to; a removed or switched pairing never gets it back.
        val requestInstance = coordinator.activeInstanceId
        try {
            val files = cl.botConversationFiles(chatId)
            if (!coordinator.holdsReadAuthority(cl, requestInstance)) return@LaunchedEffect
            index = files
            message = null
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            message = resources.getString(R.string.bot_files_unavailable)
        }
    }

    ModalBottomSheet(onDismissRequest = onDismiss, containerColor = palette.raised) {
        Column(Modifier.fillMaxWidth().padding(horizontal = AidenUi.ScreenGutter).padding(bottom = 24.dp)) {
            val open = document
            Text(
                text = open?.displayPath ?: stringResource(R.string.bot_menu_files),
                style = MaterialTheme.typography.titleLarge,
                color = palette.foreground,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.padding(bottom = 12.dp)
            )
            when {
                open != null -> {
                    Column(Modifier.heightIn(max = 480.dp).verticalScroll(rememberScrollState())) {
                        Text(open.content, style = MaterialTheme.typography.bodyMedium.copy(fontFamily = FontFamily.Monospace), color = palette.foreground)
                    }
                    TextButton(onClick = { document = null }) { Text(stringResource(R.string.bot_files_back), color = palette.accent) }
                }
                message != null -> Text(message.orEmpty(), color = palette.secondary)
                index == null -> {
                    val loadingDescription = stringResource(R.string.bot_files_loading)
                    Column(
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                        modifier = Modifier.clearAndSetSemantics { contentDescription = loadingDescription }
                    ) {
                        repeat(3) { AidenSkeletonBlock(height = 48.dp, shape = MaterialTheme.shapes.medium) }
                    }
                }
                else -> {
                    val entries = index?.entries.orEmpty()
                    if (entries.isEmpty()) {
                        Text(stringResource(R.string.bot_files_empty), color = palette.secondary)
                    } else {
                        LazyColumn(Modifier.heightIn(max = 480.dp)) {
                            items(entries, key = { it.id }) { entry ->
                                AidenBotFileRow(entry) {
                                    val cl = client ?: return@AidenBotFileRow
                                    if (entry.kind != AidenWorkspaceFileKind.FILE) return@AidenBotFileRow
                                    scope.launch {
                                        try {
                                            document = cl.botConversationFile(chatId, entry.id)
                                        } catch (e: CancellationException) {
                                            throw e
                                        } catch (_: Exception) {
                                            message = resources.getString(R.string.bot_files_open_failed)
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun AidenBotFileRow(entry: AidenWorkspaceFileEntry, onClick: () -> Unit) {
    val palette = AidenTheme.palette
    Surface(onClick = onClick, color = palette.raised, shape = MaterialTheme.shapes.medium, modifier = Modifier.fillMaxWidth()) {
        Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.heightIn(min = 48.dp).padding(horizontal = 8.dp)) {
            Icon(
                if (entry.kind == AidenWorkspaceFileKind.FILE) Icons.AutoMirrored.Filled.InsertDriveFile else Icons.Default.Folder,
                contentDescription = null,
                tint = palette.secondary,
                modifier = Modifier.size(20.dp)
            )
            Spacer(Modifier.width(12.dp))
            Text(entry.displayPath, color = palette.foreground, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
}
