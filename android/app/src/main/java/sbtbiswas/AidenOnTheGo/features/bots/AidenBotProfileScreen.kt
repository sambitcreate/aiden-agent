package sbtbiswas.AidenOnTheGo.features.bots

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.animateColorAsState
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.CloudOff
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Description
import androidx.compose.material.icons.filled.HideImage
import androidx.compose.material.icons.filled.MoreHoriz
import androidx.compose.material.icons.filled.PhotoLibrary
import androidx.compose.material.icons.filled.Tune
import androidx.compose.material.icons.outlined.Checklist
import androidx.compose.material.icons.outlined.Forum
import androidx.compose.material.icons.outlined.NotificationsActive
import androidx.compose.material.icons.outlined.PauseCircle
import androidx.compose.material.icons.outlined.PlayCircle
import androidx.compose.material.icons.outlined.Tune
import androidx.compose.material.icons.outlined.VerifiedUser
import androidx.compose.material3.*
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.*
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.remote.AidenConnectionState
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.features.shared.AidenReadPresentation
import sbtbiswas.AidenOnTheGo.models.*
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogConfirmButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogDismissButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenEmptyState
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenPrimaryButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonBlock
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTonalButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReadableWidth
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import java.time.Instant

/**
 * The patch that saves an inline name or subtitle edit, or null when nothing changed or
 * the name was cleared (a Bot always keeps a name).
 */
fun aidenBotIdentityTextPatch(bot: AidenBotDetail, name: String, subtitle: String): AidenBotIdentityPatch? {
    val nextName = name.trim().take(AidenBotWire.MAX_NAME_LENGTH)
    val nextSubtitle = aidenBotSubtitle(subtitle)
    val nameChanged = nextName.isNotEmpty() && nextName != bot.name
    val subtitleChanged = nextSubtitle != bot.purpose
    if (!nameChanged && !subtitleChanged) return null
    return AidenBotIdentityPatch(
        name = if (nameChanged) nextName else null,
        purpose = if (subtitleChanged) nextSubtitle else null
    )
}

/** Reads a picked Gallery photo, refusing anything larger than the normalizer accepts. */
private suspend fun aidenReadPickedPhoto(context: Context, uri: Uri): ByteArray = withContext(Dispatchers.IO) {
    val limit = AidenBotGeneratedAvatarNormalizer.MAX_SOURCE_BYTES
    context.contentResolver.openInputStream(uri)?.use { input ->
        val output = java.io.ByteArrayOutputStream()
        val buffer = ByteArray(64 * 1024)
        while (true) {
            val read = input.read(buffer)
            if (read < 0) break
            output.write(buffer, 0, read)
            if (output.size() > limit) throw AidenBotGeneratedAvatarError.SourceTooLarge
        }
        output.toByteArray()
    } ?: throw AidenBotGeneratedAvatarError.InvalidImage
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenBotProfileScreen(
    botId: String,
    coordinator: AidenRemoteCoordinator,
    onNavigateBack: () -> Unit,
    onNavigateToChat: (String) -> Unit,
    onNavigateToEditBot: (String) -> Unit,
    onNavigateToMemory: (String) -> Unit = {},
    onNavigateToWatches: (String) -> Unit = {},
    onNavigateToPeers: (String) -> Unit = {},
    onNavigateToRoutineModels: (String) -> Unit = {},
    onNavigateToOpenWork: (String) -> Unit = {},

    onNavigateToAllowed: (String) -> Unit = {},
    onBotMutated: () -> Unit = {},
    botDeleter: AidenBotDeleter? = null,
    onBotDeleted: () -> Unit = onNavigateBack,
    onOpenChat: (() -> Unit)? = null,
    onStartVoice: (() -> Unit)? = null
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val resources = LocalResources.current
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    val focusManager = LocalFocusManager.current
    val client by coordinator.client.collectAsStateWithLifecycle()
    val connectionState by coordinator.connectionState.collectAsStateWithLifecycle()
    val serverInfo by coordinator.serverInfo.collectAsStateWithLifecycle()
    val botList by coordinator.botCache.botList.collectAsStateWithLifecycle()
    var profileNow by remember { mutableStateOf(Instant.now()) }
    LaunchedEffect(Unit) {
        while (true) {
            delay(30_000)
            profileNow = Instant.now()
        }
    }

    var bot by remember(botId) { mutableStateOf(coordinator.botCache.getBotDetail(botId)) }
    var isLoading by remember(botId) { mutableStateOf(false) }
    var isRefreshing by remember(botId) { mutableStateOf(false) }
    // Bumped by Try Again and PullToRefresh to rerun the read.
    var readAttempt by remember(botId) { mutableIntStateOf(0) }
    var loadFailed by remember(botId) { mutableStateOf(false) }
    var nameText by remember(botId) { mutableStateOf(bot?.name.orEmpty()) }
    var subtitleText by remember(botId) { mutableStateOf(bot?.purpose.orEmpty()) }
    var showMenu by remember { mutableStateOf(false) }
    var showPhotoMenu by remember { mutableStateOf(false) }
    var showAdvanced by remember { mutableStateOf(false) }
    var confirmingDelete by remember { mutableStateOf(false) }
    var confirmingPhotoRemoval by remember { mutableStateOf(false) }
    var isDeleting by remember { mutableStateOf(false) }
    var actionError by remember { mutableStateOf<String?>(null) }
    var pendingPhotoPreview by remember(botId) { mutableStateOf<Bitmap?>(null) }
    var pendingPhotoPickId by remember(botId) { mutableLongStateOf(0L) }
    val scrollState = rememberScrollState()
    // Name, subtitle and character edits apply at once and save in the background (R15).
    val saveHost = remember(client) { coordinator.botSaveHost() }
    var editor by remember(botId) { mutableStateOf<AidenBotIdentityEditor?>(null) }
    LaunchedEffect(botId, bot != null, client) {
        val current = bot ?: return@LaunchedEffect
        editor = coordinator.botIdentityEditor(current)
    }
    val editState = editor?.state?.collectAsStateWithLifecycle()?.value
    val avatarModel = remember(botId) { AidenBotGeneratedAvatarModel(coordinator, botId, coordinator.botCache) }
    val photoPhase by avatarModel.phase.collectAsStateWithLifecycle()
    val photoError by avatarModel.errorMessage.collectAsStateWithLifecycle()
    val canDelete = aidenBotDeleteAvailable(serverInfo, botDeleter)
    // Revision 37: Pause Bot / Resume Bot, one at a time, reusing a key whose outcome is unknown.
    val pauseControl = remember(botId, client) { AidenBotPauseControl() }
    var isChangingPause by remember(botId) { mutableStateOf(false) }
    val canPause = aidenBotOffersPause(
        serverInfo,
        canWriteBots = coordinator.installationStore.activeInstallation?.canWriteBots == true,
        bot = bot
    )

    /**
     * A Bot for the page and every screen. [confirmed] is the Mac's answer, kept on disk; an
     * Advanced Save on its way (or its rollback) is only shown. Pinned either way: a Bot from
     * another pairing's save never lands in this one's cache.
     */
    fun accept(detail: AidenBotDetail, confirmed: Boolean) {
        bot = detail
        nameText = detail.name
        subtitleText = detail.purpose
        if (confirmed) saveHost.cache(detail) else saveHost.show(detail)
        editor?.adopt(detail)
        onBotMutated()
    }

    // What the editor shows (an edit, a rollback, the Mac's Bot) is what the page shows. Text the
    // person hasn't touched since follows it; what they are typing stays.
    LaunchedEffect(editState?.bot) {
        val shown = editState?.bot ?: return@LaunchedEffect
        val before = bot
        if (before == null || nameText == before.name) nameText = shown.name
        if (before == null || subtitleText == before.purpose) subtitleText = shown.purpose
        bot = shown
    }
    // A save the Mac confirmed: the list behind rereads.
    var wasSaving by remember { mutableStateOf(false) }
    LaunchedEffect(editState?.isSaving) {
        val saving = editState?.isSaving == true
        if (wasSaving && !saving && editState?.failure == null) onBotMutated()
        wasSaving = saving
    }

    LaunchedEffect(client, botId, connectionState, readAttempt) {
        val cl = client ?: run {
            isLoading = false
            return@LaunchedEffect
        }
        // The pairing this read belongs to; a removed or switched pairing never gets it back.
        val requestInstance = coordinator.activeInstanceId
        isLoading = true
        loadFailed = false
        try {
            val fresh = cl.bot(botId)
            if (!coordinator.holdsReadAuthority(cl, requestInstance)) return@LaunchedEffect
            loadFailed = false
            // An edit still saving shows over the read; it settles on the Mac's own answer.
            if (editor?.isBusy == true) return@LaunchedEffect
            bot = fresh
            nameText = fresh.name
            subtitleText = fresh.purpose
            saveHost.cache(fresh)
            editor?.adopt(fresh)
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            loadFailed = bot == null
        } finally {
            isLoading = false
        }
    }

    val allowedInstallations by coordinator.installationStore.installations.collectAsStateWithLifecycle()
    val allowedActiveId by coordinator.installationStore.activeInstallationId.collectAsStateWithLifecycle()
    val allowedInstallation = allowedInstallations.firstOrNull { it.id == allowedActiveId }
    val supportsAllowed = aidenBotAllowedSupported(allowedInstallation)
    val allowedController = remember(botId, client, supportsAllowed, allowedInstallation?.id, allowedInstallation?.deviceCapabilities, allowedInstallation?.serverCapabilities) {
        client?.takeIf { supportsAllowed }?.let { cl ->
            val requestInstance = coordinator.activeInstanceId
            val grants = allowedInstallation?.deviceCapabilities
            val offered = allowedInstallation?.serverCapabilities
            AidenBotAllowedController(botId, AidenRemoteBotAllowedTransport(cl)) {
                coordinator.holdsReadAuthority(cl, requestInstance) && aidenBotAllowedSupported(coordinator.installationStore.activeInstallation) && coordinator.installationStore.activeInstallation?.deviceCapabilities == grants && coordinator.installationStore.activeInstallation?.serverCapabilities == offered
            }
        }
    }
    DisposableEffect(allowedController) { onDispose { allowedController?.invalidate() } }
    LifecycleResumeEffect(allowedController) {
        val job = scope.launch { allowedController?.load() }
        onPauseOrDispose { job.cancel() }
    }
    val allowedState = allowedController?.state?.collectAsStateWithLifecycle()?.value

    // Profile → Memory's glance (revision 27). A failed read keeps the card opening the page.
    val supportsMemory = serverInfo?.supportsBotMemory == true
    var memory by remember(botId) { mutableStateOf<AidenBotMemory?>(null) }
    var memoryLoading by remember(botId) { mutableStateOf(false) }
    LifecycleResumeEffect(client, botId, supportsMemory) {
        val cl = client
        val job = if (cl != null && supportsMemory) scope.launch {
            val requestInstance = coordinator.activeInstanceId
            memoryLoading = true
            try {
                val view = cl.botMemory(botId)
                if (coordinator.holdsReadAuthority(cl, requestInstance)) memory = view
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                // Keep the last memory; the card still opens the page.
            } finally {
                if (coordinator.holdsReadAuthority(cl, requestInstance)) memoryLoading = false
            }
        } else null
        onPauseOrDispose { job?.cancel() }
    }

    // What the Bot can use, from the Mac's catalog for this Bot.
    var catalog by remember(botId) { mutableStateOf<AidenBotCapabilityCatalog?>(null) }
    var catalogLoading by remember(botId) { mutableStateOf(false) }
    LaunchedEffect(client, botId, connectionState) {
        val cl = client ?: return@LaunchedEffect
        if (connectionState != AidenConnectionState.CONNECTED) return@LaunchedEffect
        val requestInstance = coordinator.activeInstanceId
        catalogLoading = true
        try {
            val fresh = cl.botCapabilityCatalog(botId)
            if (coordinator.holdsReadAuthority(cl, requestInstance)) catalog = fresh
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            // Keep any catalog already read; access still opens Advanced.
        } finally {
            if (coordinator.holdsReadAuthority(cl, requestInstance)) catalogLoading = false
        }
    }

    // Each edit shows at once and saves when the Mac is reachable; a failed one goes back (R15).
    fun saveText() {
        val current = bot ?: return
        val patch = aidenBotIdentityTextPatch(current, nameText, subtitleText)
        if (patch == null) {
            if (nameText.isBlank()) nameText = current.name
            return
        }
        val ed = editor ?: return
        actionError = null
        saveHost.launch { ed.edit(patch) }
    }

    fun saveCharacter(recipe: AidenBotAvatarRecipe) {
        val current = bot ?: return
        val patch = aidenBotCharacterPatch(current, recipe) ?: return
        val ed = editor ?: return
        actionError = null
        saveHost.launch { ed.edit(patch) }
    }

    // Counts photo picks so a slow read of an earlier pick cannot replace a later one.
    val photoPicks = remember { java.util.concurrent.atomic.AtomicLong() }
    val photoUploads = remember { Mutex() }
    val photoPicker = rememberLauncherForActivityResult(ActivityResultContracts.PickVisualMedia()) { uri ->
        if (bot == null || uri == null) return@rememberLauncherForActivityResult
        val pick = photoPicks.incrementAndGet()
        scope.launch {
            val bytes = try {
                aidenReadPickedPhoto(context, uri)
            } catch (e: CancellationException) {
                throw e
            } catch (e: AidenBotGeneratedAvatarError) {
                if (pick == photoPicks.get()) actionError = e.messageText
                return@launch
            } catch (_: Exception) {
                if (pick == photoPicks.get()) actionError = AidenBotGeneratedAvatarError.InvalidImage.messageText
                return@launch
            }
            if (pick != photoPicks.get()) return@launch
            val ready = try {
                avatarModel.setCandidate(bytes)
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                false
            }
            if (!ready || pick != photoPicks.get()) return@launch
            val preview = withContext(Dispatchers.Default) {
                val opts = BitmapFactory.Options().apply { inSampleSize = 2 }
                BitmapFactory.decodeByteArray(bytes, 0, bytes.size, opts)
                    ?: BitmapFactory.decodeByteArray(bytes, 0, bytes.size)
            }
            if (pick == photoPicks.get()) {
                pendingPhotoPreview = preview
                pendingPhotoPickId = pick
                actionError = null
            }
        }
    }

    fun confirmPendingPhotoUpload() {
        val currentBot = bot ?: return
        val pick = pendingPhotoPickId
        scope.launch {
            photoUploads.withLock {
                if (pick != photoPicks.get() || !avatarModel.hasCandidate) return@withLock
                val target = bot ?: currentBot
                var updated: AidenBotDetail? = null
                avatarModel.uploadAvatar(target.id, avatarModel.expectedAvatarRevision(target)) { updated = it }
                if (updated != null) {
                    pendingPhotoPreview = null
                    accept(updated, confirmed = true)
                }
            }
        }
    }

    fun togglePaused() {
        val cl = client ?: return
        val current = bot ?: return
        if (isChangingPause) return
        val paused = current.paused
        val pairing = coordinator.activeInstanceId
        isChangingPause = true
        actionError = null
        scope.launch {
            try {
                val next = pauseControl.set(AidenRemoteBotPauseTransport(cl), current, pause = !paused)
                if (next != null && coordinator.holdsReadAuthority(cl, pairing)) {
                    bot = next
                    onBotMutated()
                    readAttempt += 1
                }
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                actionError = resources.getString(
                    if (paused) R.string.bot_profile_resume_failed else R.string.bot_profile_pause_failed,
                    current.name
                )
            } finally {
                isChangingPause = false
            }
        }
    }

    val headerWash = bot?.let { aidenBotWashColor(aidenBotAvatarPresentation(it.avatar.semantic).color, palette) } ?: palette.canvas
    val headerScrolledAway by remember { derivedStateOf { scrollState.value > 160 } }
    val topBarColor by animateColorAsState(
        targetValue = if (bot != null && !headerScrolledAway) headerWash else palette.canvas,
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "BotProfileTopBarWash"
    )

    Scaffold(
        containerColor = palette.canvas,
        topBar = {
            val showsUp = sbtbiswas.AidenOnTheGo.navigation.LocalAidenShowsUpNavigation.current
            TopAppBar(
                title = {},
                navigationIcon = {
                    if (showsUp) {
                        IconButton(onClick = onNavigateBack) {
                            Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = stringResource(R.string.action_back), tint = palette.foreground)
                        }
                    }
                },
                actions = {
                    Box {
                        IconButton(onClick = { showMenu = true }, enabled = bot != null) {
                            Icon(Icons.Default.MoreHoriz, contentDescription = stringResource(R.string.action_more_options), tint = palette.foreground)
                        }
                        DropdownMenu(expanded = showMenu, onDismissRequest = { showMenu = false }, containerColor = palette.raised) {
                            DropdownMenuItem(
                                text = { Text(stringResource(R.string.bot_advanced_title)) },
                                leadingIcon = { Icon(Icons.Default.Tune, contentDescription = null) },
                                onClick = {
                                    showMenu = false
                                    showAdvanced = true
                                }
                            )
                            if (canPause) {
                                val paused = bot?.paused == true
                                DropdownMenuItem(
                                    text = { Text(stringResource(if (paused) R.string.bot_menu_resume else R.string.bot_menu_pause)) },
                                    leadingIcon = {
                                        Icon(if (paused) Icons.Outlined.PlayCircle else Icons.Outlined.PauseCircle, contentDescription = null)
                                    },
                                    enabled = !isChangingPause,
                                    onClick = {
                                        showMenu = false
                                        togglePaused()
                                    }
                                )
                            }
                            if (canDelete) {
                                DropdownMenuItem(
                                    text = { Text(stringResource(R.string.bot_delete_confirm), color = aidenBotErrorTextColor()) },
                                    leadingIcon = { Icon(Icons.Default.Delete, contentDescription = null, tint = palette.danger) },
                                    onClick = {
                                        showMenu = false
                                        confirmingDelete = true
                                    }
                                )
                            }
                        }
                    }
                },
                colors = TopAppBarDefaults.topAppBarColors(containerColor = topBarColor)
            )
        }
    ) { padding ->
        val current = bot
        val presentation = AidenReadPresentation.of(
            hasContent = current != null,
            isFetching = isLoading,
            // Connecting is not settled: skeletons, never a "connect" screen, until it fails (R14).
            hasSettled = loadFailed || connectionState == AidenConnectionState.NEEDS_PAIRING,
            failed = loadFailed
        )
        when {
            current == null && presentation == AidenReadPresentation.SKELETON -> AidenBotProfileSkeleton(Modifier.padding(padding))
            current == null -> AidenEmptyState(
                icon = Icons.Default.CloudOff,
                title = stringResource(R.string.bot_profile_unavailable_title),
                body = if (client == null) stringResource(R.string.bot_profile_unavailable_connect) else stringResource(R.string.bot_profile_unavailable_failed),
                modifier = Modifier.fillMaxSize().padding(padding),
                action = if (client != null) {
                    { AidenTonalButton(text = stringResource(R.string.action_try_again), onClick = { readAttempt += 1 }) }
                } else null
            )
            else -> PullToRefreshBox(
                isRefreshing = isRefreshing,
                onRefresh = {
                    if (isRefreshing) return@PullToRefreshBox
                    scope.launch {
                        isRefreshing = true
                        try {
                            readAttempt += 1
                            allowedController?.load()
                            val cl = client
                            val requestInstance = coordinator.activeInstanceId
                            if (cl != null && supportsMemory) {
                                runCatching { cl.botMemory(botId) }.getOrNull()?.let { view ->
                                    if (coordinator.holdsReadAuthority(cl, requestInstance)) memory = view
                                }
                            }
                            if (cl != null) {
                                runCatching { cl.botCapabilityCatalog(botId) }.getOrNull()?.let { fresh ->
                                    if (coordinator.holdsReadAuthority(cl, requestInstance)) catalog = fresh
                                }
                            }
                            onBotMutated()
                        } finally {
                            isRefreshing = false
                        }
                    }
                },
                modifier = Modifier
                    .fillMaxSize()
                    .padding(padding)
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxSize()
                        .imePadding()
                        .verticalScroll(scrollState),
                    horizontalAlignment = Alignment.CenterHorizontally
                ) {
                    val changePhotoLabel = stringResource(R.string.bot_profile_change_photo)
                    val photoOptionsLabel = stringResource(R.string.bot_profile_photo_options)
                    val listed = botList?.bots?.firstOrNull { it.id == current.id }
                    val headerLine = AidenBotProfileGlance.headerLine(
                        machineName = coordinator.installationStore.activeInstallation?.name,
                        sessionState = current.sessionState,
                        paused = current.paused,
                        lastActive = listed?.lastActiveAt,
                        now = profileNow,
                        pausedWord = stringResource(R.string.bots_status_paused),
                        workingWord = stringResource(R.string.bots_status_working),
                        needsModelWord = stringResource(R.string.bot_glance_needs_model),
                        unavailableWord = stringResource(R.string.bot_glance_unavailable),
                        runsOnFormat = stringResource(R.string.bot_glance_runs_on),
                        activeAgoFormat = stringResource(R.string.bot_glance_active_ago),
                        justNow = stringResource(R.string.bots_age_just_now),
                        minutesAgoFormat = stringResource(R.string.bots_age_minutes),
                        hoursAgoFormat = stringResource(R.string.bots_age_hours),
                        daysAgoFormat = stringResource(R.string.bots_age_days)
                    )
                    AidenBotProfileGlanceHeader(
                        avatar = current.avatar,
                        name = current.name,
                        line = headerLine,
                        coordinator = coordinator,
                        botId = current.id,
                        state = if (!current.paused && current.sessionState == AidenBotSessionState.RUNNING) AidenBotAvatarState.THINKING else null,
                        onAvatarClick = { showPhotoMenu = true },
                        avatarClickLabel = changePhotoLabel,
                        avatarOverlay = {
                            val candidateBitmap = pendingPhotoPreview
                            if (candidateBitmap != null) {
                                Image(
                                    bitmap = candidateBitmap.asImageBitmap(),
                                    contentDescription = stringResource(R.string.bot_profile_photo_preview_cd),
                                    contentScale = ContentScale.Crop,
                                    modifier = Modifier
                                        .size(96.dp)
                                        .clip(CircleShape)
                                        .align(Alignment.Center)
                                )
                            }
                            // A photo on its way shimmers over the face, never a spinner (R15).
                            if (photoPhase == AidenBotGeneratedAvatarPhase.UPLOADING || photoPhase == AidenBotGeneratedAvatarPhase.REVERTING) {
                                val saving = stringResource(R.string.bot_avatar_saving)
                                AidenSkeletonBlock(
                                    width = 96.dp,
                                    height = 96.dp,
                                    shape = CircleShape,
                                    modifier = Modifier.align(Alignment.Center).alpha(0.7f).semantics { stateDescription = saving }
                                )
                            }
                            Box(Modifier.align(Alignment.BottomEnd)) {
                                Surface(
                                    onClick = { showPhotoMenu = true },
                                    shape = CircleShape,
                                    color = MaterialTheme.colorScheme.surfaceContainerHigh,
                                    modifier = Modifier
                                        .size(36.dp)
                                        .semantics { contentDescription = photoOptionsLabel }
                                ) {
                                    Box(contentAlignment = Alignment.Center) {
                                        Icon(Icons.Default.MoreHoriz, contentDescription = null, tint = palette.foreground, modifier = Modifier.size(18.dp))
                                    }
                                }
                                DropdownMenu(expanded = showPhotoMenu, onDismissRequest = { showPhotoMenu = false }, containerColor = palette.raised) {
                                    DropdownMenuItem(
                                        text = { Text(stringResource(R.string.bot_profile_choose_photo)) },
                                        leadingIcon = { Icon(Icons.Default.PhotoLibrary, contentDescription = null) },
                                        onClick = {
                                            showPhotoMenu = false
                                            photoPicker.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly))
                                        }
                                    )
                                    if (current.avatar.asset != null) {
                                        DropdownMenuItem(
                                            text = { Text(stringResource(R.string.bot_profile_remove_photo)) },
                                            leadingIcon = { Icon(Icons.Default.HideImage, contentDescription = null) },
                                            onClick = {
                                                showPhotoMenu = false
                                                confirmingPhotoRemoval = true
                                            }
                                        )
                                    }
                                }
                            }
                        }
                    )
                    Column(
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(24.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .aidenReadableWidth()
                            .padding(horizontal = AidenUi.ScreenGutter, vertical = 12.dp)
                    ) {
                        if (pendingPhotoPreview != null) {
                            val isUploading = photoPhase == AidenBotGeneratedAvatarPhase.UPLOADING
                            Row(
                                horizontalArrangement = Arrangement.spacedBy(12.dp),
                                verticalAlignment = Alignment.CenterVertically
                            ) {
                                AidenTonalButton(
                                    text = stringResource(R.string.action_cancel),
                                    enabled = !isUploading,
                                    onClick = {
                                        photoPicks.incrementAndGet()
                                        pendingPhotoPreview = null
                                    }
                                )
                                AidenPrimaryButton(
                                    text = if (isUploading) stringResource(R.string.action_saving) else stringResource(R.string.bot_profile_use_photo),
                                    enabled = !isUploading && avatarModel.hasCandidate,
                                    onClick = ::confirmPendingPhotoUpload
                                )
                            }
                        }
                        photoError?.let { Text(it, color = aidenBotErrorTextColor(), style = MaterialTheme.typography.bodySmall) }

                        val actionTiles = AidenBotProfileGlance.actions(
                            offersVoice = onStartVoice != null,
                            canPause = canPause,
                            paused = current.paused
                        ).map { action ->
                            AidenBotActionTileItem(
                                action = action,
                                title = stringResource(action.titleRes),
                                enabled = when (action) {
                                    AidenBotGlanceAction.PAUSE, AidenBotGlanceAction.RESUME -> !isChangingPause
                                    else -> true
                                },
                                onClick = {
                                    when (action) {
                                        AidenBotGlanceAction.CHAT -> {
                                            if (onOpenChat != null) {
                                                onOpenChat()
                                            } else {
                                                val chatId = aidenCanonicalBotConversations(
                                                    coordinator.botCache.botConversations.value?.conversations.orEmpty()
                                                ).firstOrNull { it.botId == current.id }?.chatId
                                                if (chatId != null) onNavigateToChat(chatId) else onNavigateBack()
                                            }
                                        }
                                        AidenBotGlanceAction.VOICE -> onStartVoice?.invoke()
                                        AidenBotGlanceAction.PAUSE, AidenBotGlanceAction.RESUME -> togglePaused()
                                    }
                                }
                            )
                        }
                        AidenBotActionTiles(tiles = actionTiles)

                        Surface(color = palette.raised, shape = MaterialTheme.shapes.large, modifier = Modifier.fillMaxWidth()) {
                            Column {
                                AidenBotInlineField(
                                    value = nameText,
                                    onValueChange = { nameText = it.take(AidenBotWire.MAX_NAME_LENGTH) },
                                    placeholder = stringResource(R.string.bot_field_name),
                                    style = MaterialTheme.typography.titleLarge.copy(fontWeight = FontWeight.SemiBold, color = palette.foreground),
                                    onCommit = { saveText() },
                                    onDone = { focusManager.clearFocus() }
                                )
                                HorizontalDivider(color = palette.canvas, modifier = Modifier.padding(horizontal = 16.dp))
                                AidenBotInlineField(
                                    value = subtitleText,
                                    onValueChange = { subtitleText = it.take(AidenBotWire.MAX_PURPOSE_LENGTH) },
                                    placeholder = stringResource(R.string.bot_profile_subtitle_placeholder),
                                    style = MaterialTheme.typography.bodyLarge.copy(color = palette.secondary),
                                    onCommit = { saveText() },
                                    onDone = { focusManager.clearFocus() }
                                )
                            }
                        }

                        // Never held back while a save runs: each pick shows at once and saves after the last.
                        AidenBotCharacterCard(
                            recipe = AidenBotCharacter.recipe(current.avatar.semantic),
                            onChange = ::saveCharacter
                        )

                        Surface(
                            onClick = { onNavigateToEditBot(current.id) },
                            color = palette.raised,
                            shape = MaterialTheme.shapes.large,
                            modifier = Modifier.fillMaxWidth()
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                modifier = Modifier.heightIn(min = 56.dp).padding(horizontal = 16.dp)
                            ) {
                                Icon(Icons.Default.Description, contentDescription = null, tint = palette.secondary, modifier = Modifier.size(20.dp))
                                Spacer(Modifier.width(12.dp))
                                Text(stringResource(R.string.bot_profile_instructions), style = MaterialTheme.typography.bodyLarge, color = palette.foreground, modifier = Modifier.weight(1f))
                                Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null, tint = palette.secondary)
                            }
                        }

                        if (serverInfo?.supportsBotRoutines == true) {
                            AidenBotRoutinesSection(
                                botId = current.id,
                                client = client,
                                offersSuggestions = serverInfo?.supportsBotProactive == true
                            )
                        }

                        if (supportsMemory) {
                            AidenBotMemoryChipsCard(
                                memory = memory,
                                onManage = { onNavigateToMemory(current.id) },
                                isLoading = memoryLoading
                            )
                        }
                        val currentCatalog = catalog
                        if (currentCatalog != null) {
                            AidenBotCanUseCard(
                                items = AidenBotProfileGlance.canUseItems(
                                    access = current.access,
                                    catalog = currentCatalog,
                                    shellLabel = stringResource(R.string.bot_glance_shell)
                                ),
                                onManage = { showAdvanced = true }
                            )
                        } else if (catalogLoading) {
                            AidenBotCanUseCard(
                                items = emptyList(),
                                onManage = { showAdvanced = true },
                                isLoading = true
                            )
                        } else {
                            Surface(
                                onClick = { showAdvanced = true },
                                color = palette.raised,
                                shape = MaterialTheme.shapes.large,
                                modifier = Modifier.fillMaxWidth()
                            ) {
                                Column(Modifier.padding(horizontal = 16.dp, vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                                    Text(
                                        stringResource(R.string.bot_glance_can_use_title),
                                        style = MaterialTheme.typography.titleSmall,
                                        fontWeight = FontWeight.SemiBold,
                                        color = palette.secondary
                                    )
                                    Row(verticalAlignment = Alignment.CenterVertically) {
                                        Text(current.access.summary, style = MaterialTheme.typography.bodyLarge, color = palette.foreground, modifier = Modifier.weight(1f))
                                        Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null, tint = palette.secondary)
                                    }
                                }
                            }
                        }

                        val moreRows = buildList<AidenBotProfileMoreRow> {
                            if (supportsAllowed) {
                                add(
                                    AidenBotProfileMoreRow(
                                        icon = Icons.Outlined.VerifiedUser,
                                        title = stringResource(R.string.bot_profile_allowed_without_asking),
                                        summary = allowedState?.countSummary,
                                        onClick = { onNavigateToAllowed(current.id) }
                                    )
                                )
                            }
                            if (serverInfo?.supportsBotOpenWork == true) {
                                add(
                                    AidenBotProfileMoreRow(
                                        icon = Icons.Outlined.Checklist,
                                        title = stringResource(R.string.bot_open_work_title),
                                        onClick = { onNavigateToOpenWork(current.id) }
                                    )
                                )
                            }
                            if (serverInfo?.supportsBotPeers == true) {
                                add(
                                    AidenBotProfileMoreRow(
                                        icon = Icons.Outlined.Forum,
                                        title = stringResource(R.string.bot_peers_title),
                                        onClick = { onNavigateToPeers(current.id) }
                                    )
                                )
                            }
                            if (serverInfo?.supportsBotRoutineModels == true) {
                                add(
                                    AidenBotProfileMoreRow(
                                        icon = Icons.Outlined.Tune,
                                        title = stringResource(R.string.bot_routine_models_title),
                                        onClick = { onNavigateToRoutineModels(current.id) }
                                    )
                                )
                            }
                            if (serverInfo?.supportsBotWatches == true) {
                                add(
                                    AidenBotProfileMoreRow(
                                        icon = Icons.Outlined.NotificationsActive,
                                        title = stringResource(R.string.bot_watches_title),
                                        onClick = { onNavigateToWatches(current.id) }
                                    )
                                )
                            }
                        }
                        if (moreRows.isNotEmpty()) {
                            AidenBotProfileMoreCard(rows = moreRows)
                        }

                        (editState?.failure?.let { stringResource(aidenBotSaveFailureText(it)) } ?: actionError)?.let {
                            Text(it, color = aidenBotErrorTextColor(), style = MaterialTheme.typography.bodySmall)
                        }
                    }
                }
            }
        }
    }

    val current = bot
    if (showAdvanced && current != null) {
        AidenBotAdvancedSheet(
            messagingCoordinator = coordinator,
            bot = current,
            client = client,
            onDismiss = { showAdvanced = false },
            // Save applies at once (R15): the optimistic Bot now, the Mac's when it answers.
            onSaved = {
                accept(it, confirmed = false)
                showAdvanced = false
            },
            saveHost = saveHost,
            // The Mac's Bot is already kept by the save; a rollback is only shown.
            onSaveSettled = { accept(it, confirmed = false) },
            onSaveFailed = coordinator::presentError,
            chatActivityAvailable = aidenBotShowsChatActivity(
                serverInfo,
                hasBaseline = true,
                cachedSupport = coordinator.cachedBotActivitySupported,
                offersBotUx = coordinator.installationStore.activeInstallation?.offersBotUx == true
            ),
            chatActivityHost = remember(client) { coordinator.botChatActivityHost() },
            // The baseline only: unsaved name or subtitle edits stay, and the host has cached the pick.
            onChatActivitySaved = { bot = it }
        )
    }

    if (confirmingPhotoRemoval && current != null) {
        AlertDialog(
            onDismissRequest = { confirmingPhotoRemoval = false },
            title = { Text(stringResource(R.string.bot_profile_remove_photo_title)) },
            text = { Text(stringResource(R.string.bot_profile_remove_photo_body)) },
            confirmButton = {
                AidenDialogConfirmButton(
                    text = stringResource(R.string.bot_profile_remove_photo),
                    destructive = true,
                    onClick = {
                        confirmingPhotoRemoval = false
                        scope.launch {
                            avatarModel.deleteAvatar(current.id, avatarModel.expectedAvatarRevision(current)) { updated ->
                                scope.launch { accept(updated, confirmed = true) }
                            }
                        }
                    }
                )
            },
            dismissButton = { AidenDialogDismissButton(onClick = { confirmingPhotoRemoval = false }) },
            shape = AidenShape.Dialog,
            containerColor = palette.raised
        )
    }

    if (confirmingDelete && current != null) {
        AidenBotDeleteDialog(
            name = current.name,
            isDeleting = isDeleting,
            onDismiss = { confirmingDelete = false },
            onConfirm = {
                val cl = client
                val deleter = botDeleter
                if (cl == null || deleter == null) {
                    confirmingDelete = false
                    actionError = resources.getString(R.string.bot_delete_connect)
                    return@AidenBotDeleteDialog
                }
                scope.launch {
                    isDeleting = true
                    try {
                        coordinator.deleteBot(cl,current.id,deleter)
                        confirmingDelete = false
                        onBotMutated()
                        onBotDeleted()
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: Exception) {
                        confirmingDelete = false
                        actionError = resources.getString(R.string.bot_delete_failed)
                    } finally {
                        isDeleting = false
                    }
                }
            }
        )
    }
}

private data class AidenBotProfileMoreRow(
    val icon: ImageVector,
    val title: String,
    val summary: String? = null,
    val onClick: () -> Unit
)

/** Grouped "More" card matching iOS `AidenBotProfileMoreCard`. */
@Composable
private fun AidenBotProfileMoreCard(rows: List<AidenBotProfileMoreRow>) {
    val palette = AidenTheme.palette
    Column(modifier = Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(
            text = stringResource(R.string.bot_profile_more_title),
            style = MaterialTheme.typography.titleSmall,
            fontWeight = FontWeight.SemiBold,
            color = palette.secondary,
            modifier = Modifier.padding(horizontal = 4.dp)
        )
        Surface(
            color = palette.raised,
            shape = MaterialTheme.shapes.large,
            modifier = Modifier.fillMaxWidth()
        ) {
            Column {
                rows.forEachIndexed { index, row ->
                    if (index > 0) {
                        HorizontalDivider(color = palette.canvas, modifier = Modifier.padding(start = 52.dp))
                    }
                    Surface(
                        onClick = row.onClick,
                        color = palette.raised,
                        modifier = Modifier.fillMaxWidth()
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            modifier = Modifier
                                .heightIn(min = 56.dp)
                                .padding(horizontal = 16.dp)
                        ) {
                            Icon(row.icon, contentDescription = null, tint = palette.secondary, modifier = Modifier.size(20.dp))
                            Spacer(Modifier.width(12.dp))
                            Text(
                                text = row.title,
                                style = MaterialTheme.typography.bodyLarge,
                                color = palette.foreground,
                                modifier = Modifier.weight(1f)
                            )
                            row.summary?.let { summary ->
                                Text(
                                    text = summary,
                                    style = MaterialTheme.typography.bodyMedium,
                                    color = palette.secondary,
                                    modifier = Modifier.padding(end = 4.dp)
                                )
                            }
                            Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null, tint = palette.secondary)
                        }
                    }
                }
            }
        }
    }
}

/** Profile-shaped placeholders for a Bot opened with nothing saved on this phone. */
@Composable
private fun AidenBotProfileSkeleton(modifier: Modifier = Modifier) {
    val loadingDescription = stringResource(R.string.bot_profile_loading)
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(24.dp),
        modifier = modifier
            .fillMaxSize()
            .aidenReadableWidth()
            .padding(horizontal = AidenUi.ScreenGutter, vertical = 8.dp)
            .clearAndSetSemantics { contentDescription = loadingDescription }
    ) {
        AidenSkeletonBlock(width = 120.dp, height = 120.dp, shape = CircleShape)
        AidenSkeletonBlock(height = 112.dp, shape = MaterialTheme.shapes.large)
        AidenSkeletonBlock(height = 160.dp, shape = MaterialTheme.shapes.large)
        AidenSkeletonBlock(height = 56.dp, shape = MaterialTheme.shapes.large)
    }
}

/** A borderless centred field that saves when it loses focus or the keyboard's Done is pressed. */
@Composable
private fun AidenBotInlineField(
    value: String,
    onValueChange: (String) -> Unit,
    placeholder: String,
    style: TextStyle,
    onCommit: () -> Unit,
    onDone: () -> Unit
) {
    val palette = AidenTheme.palette
    var focused by remember { mutableStateOf(false) }
    Box(
        Modifier
            .fillMaxWidth()
            .heightIn(min = 56.dp)
            .padding(horizontal = 16.dp, vertical = 14.dp),
        contentAlignment = Alignment.Center
    ) {
        if (value.isEmpty()) {
            Text(placeholder, style = style.copy(color = palette.secondary), textAlign = TextAlign.Center, modifier = Modifier.fillMaxWidth())
        }
        BasicTextField(
            value = value,
            onValueChange = onValueChange,
            singleLine = true,
            textStyle = style.copy(textAlign = TextAlign.Center),
            cursorBrush = SolidColor(palette.accent),
            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
            keyboardActions = KeyboardActions(onDone = { onDone() }),
            modifier = Modifier
                .fillMaxWidth()
                .semantics { contentDescription = placeholder }
                .onFocusChanged { state ->
                    if (focused && !state.isFocused) onCommit()
                    focused = state.isFocused
                }
        )
    }
}
