package sbtbiswas.AidenOnTheGo.features.chat

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Folder
import androidx.compose.material.icons.filled.MoreHoriz
import androidx.compose.material.icons.filled.Person
import androidx.compose.material.icons.filled.SdStorage
import androidx.compose.material.icons.filled.Stop
import androidx.compose.material.icons.filled.Tune
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.CancellationException
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotAvatarState
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotCanonicalAvatarView
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotChatHeaderTags
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotChatIdentity
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotChatTopBar
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotSessionScreen
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotStatusChip
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotTileStatus
import sbtbiswas.AidenOnTheGo.features.bots.aidenBotErrorTextColor
import sbtbiswas.AidenOnTheGo.features.shell.AidenCatchUpNextToolbarButton as ShellAidenCatchUpNextToolbarButton
import sbtbiswas.AidenOnTheGo.features.bots.AidenRemoteBotAttachmentTransport
import sbtbiswas.AidenOnTheGo.features.bots.AidenRemoteBotDeleter
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.models.aidenCanonicalBotConversations
import sbtbiswas.AidenOnTheGo.networking.AidenNetworkAvailability
import sbtbiswas.AidenOnTheGo.notifications.AidenRemoteLiveNotificationManager
import sbtbiswas.AidenOnTheGo.persistence.AidenChatCache
import sbtbiswas.AidenOnTheGo.persistence.AidenChatDraftStore
import sbtbiswas.AidenOnTheGo.config.AidenVoiceInputStore
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme

/**
 * Opens a Bot's chat by Bot id. A Mac advertising `bot-durable-session-v1` serves the
 * durable session; an older Mac keeps the chat-id path, resolving (or creating) the Bot's
 * canonical conversation and showing the regular chat screen with its stream Stop.
 */
@Composable
fun AidenBotChatRoute(
    botId: String,
    coordinator: AidenRemoteCoordinator,
    chatCache: AidenChatCache,
    draftStore: AidenChatDraftStore,
    voiceInputStore: AidenVoiceInputStore,
    liveNotificationManager: AidenRemoteLiveNotificationManager?,
    networkAvailability: AidenNetworkAvailability,
    onNavigateToChat: (String) -> Unit,
    onNavigateToBotProfile: (String) -> Unit,
    onNavigateBack: () -> Unit,
    /** After a Delete from this chat; defaults to going back. */
    onBotDeleted: () -> Unit = onNavigateBack,
    /** The "Memory updated" caption opens Profile → Memory. */
    onNavigateToBotMemory: (String) -> Unit = onNavigateToBotProfile,
    onOpenPeerExchange:(String)->Unit = {},
    catchUpRemaining: Int? = null,
    onCatchUpNext: (() -> Unit)? = null,
    onCatchUpExit: (() -> Unit)? = null
) {
    val serverInfo by coordinator.serverInfo.collectAsStateWithLifecycle()
    val client by coordinator.client.collectAsStateWithLifecycle()
    val attachmentTransport = remember(botId, client) {
        client?.let { AidenRemoteBotAttachmentTransport(it) }
    }
    val palette = AidenTheme.palette
    // Read while connecting too, from the pairing's saved features, so a durable-session Mac never
    // shows the legacy spinner or creates a legacy chat before `/server` answers.
    if (coordinator.supportsBotDurableSession(serverInfo)) {
        AidenBotSessionScreen(
            botId = botId,
            coordinator = coordinator,
            attachmentTransport = attachmentTransport,
            voiceInputStore = voiceInputStore,
            onNavigateBack = onNavigateBack,
            onNavigateToBotProfile = onNavigateToBotProfile,
            onBotDeleted = onBotDeleted,
            onNavigateToBotMemory = onNavigateToBotMemory,
            onOpenPeerExchange = onOpenPeerExchange,
            catchUpRemaining = catchUpRemaining,
            onCatchUpNext = onCatchUpNext,
            onCatchUpExit = onCatchUpExit
        )
        return
    }
    var chatId by remember(botId) { mutableStateOf<String?>(null) }
    var failed by remember(botId) { mutableStateOf(false) }
    LaunchedEffect(botId, client) {
        val cl = client ?: return@LaunchedEffect
        // The pairing this read belongs to; a removed or switched pairing never gets it back.
        val requestInstance = coordinator.activeInstanceId
        try {
            val page = cl.botConversations(botId = botId)
            if (!coordinator.holdsReadAuthority(cl, requestInstance)) return@LaunchedEffect
            chatId = aidenCanonicalBotConversations(page.conversations).firstOrNull { it.botId == botId }?.chatId
                ?: cl.createBotChat(botId).id
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            failed = true
        }
    }
    val resolved = chatId
    if (resolved != null) {
        AidenChatDetailScreen(
            chatId = resolved,
            coordinator = coordinator,
            chatCache = chatCache,
            draftStore = draftStore,
            voiceInputStore = voiceInputStore,
            liveNotificationManager = liveNotificationManager,
            networkAvailability = networkAvailability,
            onNavigateToChat = onNavigateToChat,
            onNavigateToBotProfile = onNavigateToBotProfile,
            botDeleter = AidenRemoteBotDeleter,
            onNavigateBack = onNavigateBack,
            catchUpRemaining = catchUpRemaining,
            onCatchUpNext = onCatchUpNext,
            onCatchUpExit = onCatchUpExit
        )
    } else {
        Box(Modifier.fillMaxSize().background(palette.canvas), contentAlignment = Alignment.Center) {
            if (failed) {
                Text(stringResource(R.string.bot_chat_open_failed), color = palette.secondary)
            } else {
                CircularProgressIndicator(color = palette.accent)
            }
        }
    }
}

/** Guard facts for the Catch Up Next action in Chat and Bot Chat top bars. */
data class AidenCatchUpNextGuard(
    val showsButton: Boolean,
    val remainingCount: Int,
    val needsDiscardPrompt: Boolean
)

fun aidenCatchUpNextGuard(
    catchUpRemaining: Int?,
    onCatchUpNext: (() -> Unit)?,
    holdsAttachments: Boolean
): AidenCatchUpNextGuard {
    val remaining = (catchUpRemaining ?: 0).coerceAtLeast(0)
    val shows = catchUpRemaining != null && onCatchUpNext != null && catchUpRemaining >= 0
    return AidenCatchUpNextGuard(
        showsButton = shows,
        remainingCount = remaining,
        needsDiscardPrompt = shows && holdsAttachments
    )
}

fun aidenCatchUpShowsNext(catchUpRemaining: Int?, onCatchUpNext: (() -> Unit)?): Boolean =
    catchUpRemaining != null && onCatchUpNext != null && catchUpRemaining >= 0

fun aidenCatchUpNeedsDiscardPrompt(holdsAttachments: Boolean): Boolean = holdsAttachments

/**
 * The Catch Up Next action in Chat and Bot Chat top bars. [remainingCount] is accepted here so
 * callers pass the queue's remaining count and the shared button can surface it.
 */
@Composable
fun AidenCatchUpNextToolbarButton(
    remainingCount: Int?,
    holdsAttachments: Boolean,
    onNext: (() -> Unit)?,
    modifier: Modifier = Modifier,
    enabled: Boolean = true
) {
    val guard = aidenCatchUpNextGuard(remainingCount, onNext, holdsAttachments)
    if (!guard.showsButton) return
    ShellAidenCatchUpNextToolbarButton(
        onNext = onNext,
        holdsAttachments = guard.needsDiscardPrompt,
        modifier = modifier,
        enabled = enabled
    )
}

/**
 * Bot chat top bar with the Catch Up Next action in its top-bar actions while a Catch Up run is
 * active. Without Catch Up it delegates to the shared [AidenBotChatTopBar] unchanged.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenBotChatTopBarWithCatchUp(
    identity: AidenBotChatIdentity,
    coordinator: AidenRemoteCoordinator?,
    isStreaming: Boolean,
    canStop: Boolean,
    onStop: () -> Unit,
    onBack: () -> Unit,
    onOpenProfile: () -> Unit,
    onOpenFiles: (() -> Unit)?,
    onOpenMemory: (() -> Unit)? = null,
    onOpenAdvanced: (() -> Unit)? = null,
    canDelete: Boolean,
    onDelete: () -> Unit,
    avatarState: AidenBotAvatarState? = null,
    status: AidenBotTileStatus? = null,
    statusSummary: String? = null,
    catchUpRemaining: Int? = null,
    onCatchUpNext: (() -> Unit)? = null,
    onCatchUpExit: (() -> Unit)? = null,
    holdsAttachments: Boolean = false
) {
    if (!aidenCatchUpShowsNext(catchUpRemaining, onCatchUpNext)) {
        AidenBotChatTopBar(
            identity = identity,
            coordinator = coordinator,
            isStreaming = isStreaming,
            canStop = canStop,
            onStop = onStop,
            onBack = onBack,
            onOpenProfile = onOpenProfile,
            onOpenFiles = onOpenFiles,
            onOpenMemory = onOpenMemory,
            onOpenAdvanced = onOpenAdvanced,
            canDelete = canDelete,
            onDelete = onDelete,
            avatarState = avatarState,
            status = status,
            statusSummary = statusSummary
        )
        return
    }
    val palette = AidenTheme.palette
    var menuOpen by remember { mutableStateOf(false) }
    val openProfileLabel = stringResource(R.string.bot_chat_open_profile_cd, identity.name)
    TopAppBar(
        navigationIcon = {
            IconButton(onClick = onBack) {
                Icon(
                    Icons.AutoMirrored.Filled.ArrowBack,
                    contentDescription = stringResource(R.string.action_back),
                    tint = palette.foreground
                )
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
                    modifier = Modifier.heightIn(min = 40.dp).padding(start = 6.dp, end = 14.dp)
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
            if (isStreaming) {
                IconButton(onClick = onStop, enabled = canStop) {
                    Icon(
                        Icons.Default.Stop,
                        contentDescription = stringResource(R.string.action_stop),
                        tint = palette.danger
                    )
                }
            }
            if (onCatchUpExit != null) {
                IconButton(onClick = onCatchUpExit) {
                    Icon(
                        Icons.Default.Close,
                        contentDescription = stringResource(R.string.action_close),
                        tint = palette.foreground
                    )
                }
            }
            AidenCatchUpNextToolbarButton(
                remainingCount = catchUpRemaining,
                holdsAttachments = holdsAttachments,
                onNext = onCatchUpNext
            )
            Box {
                IconButton(onClick = { menuOpen = true }) {
                    Icon(
                        Icons.Default.MoreHoriz,
                        contentDescription = stringResource(R.string.action_more_options),
                        tint = palette.foreground
                    )
                }
                DropdownMenu(
                    expanded = menuOpen,
                    onDismissRequest = { menuOpen = false },
                    containerColor = palette.raised
                ) {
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
        colors = TopAppBarDefaults.topAppBarColors(
            containerColor = palette.canvas,
            titleContentColor = palette.foreground
        )
    )
}
