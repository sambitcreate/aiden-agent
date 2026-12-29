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
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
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
import androidx.compose.material3.AlertDialog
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
import androidx.compose.ui.semantics.clearAndSetSemantics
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
import sbtbiswas.AidenOnTheGo.features.bots.AidenRemoteBotAttachmentTransport
import sbtbiswas.AidenOnTheGo.features.bots.AidenRemoteBotDeleter
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceEntryPill
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenCanOfferLiveVoice
import sbtbiswas.AidenOnTheGo.features.remote.AidenConnectionState
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.models.aidenCanonicalBotConversations
import sbtbiswas.AidenOnTheGo.navigation.LocalAidenShowsUpNavigation
import sbtbiswas.AidenOnTheGo.networking.AidenNetworkAvailability
import sbtbiswas.AidenOnTheGo.notifications.AidenRemoteLiveNotificationManager
import sbtbiswas.AidenOnTheGo.persistence.AidenChatCache
import sbtbiswas.AidenOnTheGo.persistence.AidenChatDraftStore
import sbtbiswas.AidenOnTheGo.config.AidenVoiceInputStore
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogConfirmButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogDismissButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics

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
    onCatchUpExit: (() -> Unit)? = null,
    onStartLiveVoice: (() -> Unit)? = null
) {
    val serverInfo by coordinator.serverInfo.collectAsStateWithLifecycle()
    val client by coordinator.client.collectAsStateWithLifecycle()
    val connectionState by coordinator.connectionState.collectAsStateWithLifecycle()
    val installations by coordinator.installationStore.installations.collectAsStateWithLifecycle()
    val activeInstallationId by coordinator.installationStore.activeInstallationId.collectAsStateWithLifecycle()
    val activeInstallation = installations.firstOrNull { it.id == activeInstallationId }
    val canOfferLiveVoice = aidenCanOfferLiveVoice(
        installation = activeInstallation,
        server = serverInfo,
        isOnline = connectionState == AidenConnectionState.CONNECTED
    )
    val liveVoiceClick = onStartLiveVoice
    val attachmentTransport = remember(botId, client) {
        client?.let { AidenRemoteBotAttachmentTransport(it) }
    }
    val palette = AidenTheme.palette
    // Read while connecting too, from the pairing's saved features, so a durable-session Mac never
    // shows the legacy spinner or creates a legacy chat before `/server` answers.
    if (coordinator.supportsBotDurableSession(serverInfo)) {
        Box(Modifier.fillMaxSize()) {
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
            if (canOfferLiveVoice && liveVoiceClick != null) {
                AidenLiveVoiceEntryPill(
                    onClick = liveVoiceClick,
                    machineName = activeInstallation?.name,
                    modifier = Modifier
                        .align(Alignment.TopEnd)
                        .statusBarsPadding()
                        .padding(top = 8.dp, end = 56.dp)
                )
            }
        }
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
            onCatchUpExit = onCatchUpExit,
            onStartLiveVoice = onStartLiveVoice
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

/** Guard facts for the Catch Up Close action in Chat and Bot Chat top bars. */
data class AidenCatchUpExitGuard(
    val showsButton: Boolean,
    val needsDiscardPrompt: Boolean
)

fun aidenCatchUpExitGuard(
    holdsAttachments: Boolean,
    onCatchUpExit: (() -> Unit)?
): AidenCatchUpExitGuard = AidenCatchUpExitGuard(
    showsButton = onCatchUpExit != null,
    needsDiscardPrompt = onCatchUpExit != null && aidenCatchUpNeedsDiscardPrompt(holdsAttachments)
)

/** Label for the Catch Up Next action: one chat left becomes Done, earlier chats show the count. */
fun aidenCatchUpNextLabel(
    remainingCount: Int?,
    nextLabel: String = "Next",
    doneLabel: String = "Done"
): String {
    val remaining = (remainingCount ?: 0).coerceAtLeast(0)
    return if (remaining > 1) "$nextLabel ($remaining)" else doneLabel
}

@Composable
private fun AidenCatchUpDiscardDialog(
    onDismiss: () -> Unit,
    onConfirm: () -> Unit
) {
    val palette = AidenTheme.palette
    AlertDialog(
        onDismissRequest = onDismiss,
        shape = AidenShape.Dialog,
        containerColor = palette.raised,
        titleContentColor = palette.foreground,
        textContentColor = palette.secondary,
        title = {
            Text(
                text = stringResource(R.string.unified_inbox_discard_title),
                style = MaterialTheme.typography.titleLarge,
                fontWeight = FontWeight.Bold
            )
        },
        text = {
            Text(
                text = stringResource(R.string.unified_inbox_discard_message),
                style = MaterialTheme.typography.bodyMedium,
                color = palette.secondary
            )
        },
        confirmButton = {
            AidenDialogConfirmButton(
                text = stringResource(R.string.unified_inbox_discard_confirm),
                destructive = true,
                onClick = onConfirm
            )
        },
        dismissButton = {
            AidenDialogDismissButton(
                text = stringResource(R.string.unified_inbox_discard_stay),
                onClick = onDismiss
            )
        },
        modifier = Modifier.testTag("unified_inbox_discard_dialog")
    )
}

/**
 * The Catch Up Next action in Chat and Bot Chat top bars. One chat left reads Done;
 * earlier ones surface how many remain, and staged attachments ask before moving on.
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
    val next = onNext ?: return
    if (!guard.showsButton) return
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    var confirming by remember { mutableStateOf(false) }
    val label = aidenCatchUpNextLabel(
        remainingCount = guard.remainingCount,
        nextLabel = stringResource(R.string.unified_inbox_next),
        doneLabel = stringResource(R.string.action_done)
    )
    val hint = stringResource(R.string.unified_inbox_next_hint)
    val description = if (guard.remainingCount > 1) "$label, $hint" else label
    Surface(
        onClick = {
            if (enabled) {
                haptics.selection()
                if (guard.needsDiscardPrompt) confirming = true else next()
            }
        },
        enabled = enabled,
        shape = RoundedCornerShape(50),
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        contentColor = palette.foreground,
        modifier = modifier
            .heightIn(min = AidenUi.MinimumTouchTarget)
            .testTag("unified_inbox_next")
            .semantics { contentDescription = description }
    ) {
        Box(
            modifier = Modifier
                .padding(horizontal = 14.dp, vertical = 10.dp)
                .clearAndSetSemantics {},
            contentAlignment = Alignment.Center
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelLarge,
                fontWeight = FontWeight.SemiBold,
                color = palette.foreground,
                maxLines = 1
            )
        }
    }
    if (confirming) {
        AidenCatchUpDiscardDialog(
            onDismiss = { confirming = false },
            onConfirm = {
                confirming = false
                haptics.warning()
                next()
            }
        )
    }
}

/** The Catch Up Close action; staged attachments ask for confirmation before leaving. */
@Composable
fun AidenCatchUpExitToolbarButton(
    holdsAttachments: Boolean,
    onExit: () -> Unit,
    modifier: Modifier = Modifier
) {
    val guard = aidenCatchUpExitGuard(holdsAttachments, onExit)
    if (!guard.showsButton) return
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    var confirming by remember { mutableStateOf(false) }
    val closeLabel = stringResource(R.string.action_close)
    IconButton(
        onClick = {
            if (guard.needsDiscardPrompt) {
                confirming = true
            } else {
                onExit()
            }
        },
        modifier = modifier
    ) {
        Icon(
            Icons.Default.Close,
            contentDescription = closeLabel,
            tint = palette.foreground
        )
    }
    if (confirming) {
        AidenCatchUpDiscardDialog(
            onDismiss = { confirming = false },
            onConfirm = {
                confirming = false
                haptics.warning()
                onExit()
            }
        )
    }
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
    val showsUp = LocalAidenShowsUpNavigation.current
    var menuOpen by remember { mutableStateOf(false) }
    val openProfileLabel = stringResource(R.string.bot_chat_open_profile_cd, identity.name)
    TopAppBar(
        navigationIcon = {
            if (showsUp) {
                IconButton(onClick = onBack) {
                    Icon(
                        Icons.AutoMirrored.Filled.ArrowBack,
                        contentDescription = stringResource(R.string.action_back),
                        tint = palette.foreground
                    )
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
                AidenCatchUpExitToolbarButton(
                    holdsAttachments = holdsAttachments,
                    onExit = onCatchUpExit
                )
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
