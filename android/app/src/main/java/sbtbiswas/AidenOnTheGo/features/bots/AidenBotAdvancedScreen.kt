package sbtbiswas.AidenOnTheGo.features.bots

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.annotation.StringRes
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.shared.AidenModelPickerField
import sbtbiswas.AidenOnTheGo.features.shared.AidenModelPickerProvider
import sbtbiswas.AidenOnTheGo.features.shared.AidenModelRoute
import sbtbiswas.AidenOnTheGo.models.*
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.protocol.AidenBotContractException
import sbtbiswas.AidenOnTheGo.ui.theme.AidenConnectedColumn
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogConfirmButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogDismissButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenGroupCard
import sbtbiswas.AidenOnTheGo.ui.theme.AidenPrimaryButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSegmentedPillRow
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonBlock
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReadableWidth
import sbtbiswas.AidenOnTheGo.ui.theme.aidenSwitchColors
import sbtbiswas.AidenOnTheGo.ui.theme.aidenCheckboxColors

/** The Custom access choices, seeded from the Mac's current catalog. */
data class AidenBotCustomAccessDraft(
    var providerID: String,
    var modelID: String,
    var fileScopeIDs: Set<String>,
    var shellEnabled: Boolean,
    var connectionIDs: Set<String>,
    var skillIDs: Set<String>,
    var otherCapabilityIDs: Set<String>
) {
    companion object {
        fun fromCatalog(catalog: AidenBotCapabilityCatalog): AidenBotCustomAccessDraft? {
            val provider = catalog.providers.firstOrNull { it.available && it.models.any { m -> m.available } } ?: return null
            val model = provider.models.firstOrNull { it.available } ?: return null
            return AidenBotCustomAccessDraft(
                providerID = provider.id,
                modelID = model.id,
                fileScopeIDs = catalog.fileScopes.filter { it.available }.map { it.id }.toSet(),
                shellEnabled = catalog.shellAvailable,
                connectionIDs = catalog.connections.filter { it.available }.map { it.id }.toSet(),
                skillIDs = catalog.skills.filter { it.available }.map { it.id }.toSet(),
                otherCapabilityIDs = catalog.otherCapabilities.filter { it.available }.map { it.id }.toSet()
            )
        }

        fun fromAccess(access: AidenBotAccessView, catalog: AidenBotCapabilityCatalog): AidenBotCustomAccessDraft? {
            val custom = access.custom ?: return fromCatalog(catalog)
            return AidenBotCustomAccessDraft(
                providerID = custom.providerId,
                modelID = custom.modelId,
                fileScopeIDs = custom.fileScopeIds.toSet(),
                shellEnabled = custom.shellEnabled,
                connectionIDs = custom.connectionIds.toSet(),
                skillIDs = custom.skillIds.toSet(),
                otherCapabilityIDs = custom.otherCapabilityIds.toSet()
            )
        }
    }

    fun selection(): AidenBotCustomSelection = AidenBotCustomSelection(
        fileScopeIds = fileScopeIDs.sorted(),
        shellEnabled = shellEnabled,
        connectionIds = connectionIDs.sorted(),
        skillIds = skillIDs.sorted(),
        otherCapabilityIds = otherCapabilityIDs.sorted(),
        providerId = providerID,
        modelId = modelID
    )

    fun isSaveable(catalog: AidenBotCapabilityCatalog): Boolean =
        try { catalog.containsAvailable(selection()) } catch (_: Exception) { false }
}

/** Builds the access update for Full or Custom with the chosen model, or throws when the Mac can't honour it. */
fun aidenBotAccessUpdate(
    usesFullAccess: Boolean,
    custom: AidenBotCustomAccessDraft,
    catalog: AidenBotCapabilityCatalog
): AidenBotAccessUpdate {
    val model = AidenBotModelSelection(providerId = custom.providerID, modelId = custom.modelID)
    if (!catalog.containsAvailable(model.providerId, model.modelId)) {
        throw AidenBotContractException.InvalidCombination("unavailable Bot model")
    }
    if (usesFullAccess) return AidenBotAccessUpdate.full(catalog.revision, model)
    val selection = custom.selection()
    if (!catalog.containsAvailable(selection)) {
        throw AidenBotContractException.InvalidCombination("unavailable custom access")
    }
    return AidenBotAccessUpdate.custom(catalog.revision, selection)
}

/** Whether a text-only primary model needs a companion Vision/Photos model (matching iOS `AidenBotPhotoModelNeed`). */
enum class AidenBotPhotoModelNeed { NONE, CHOOSE, UNAVAILABLE }

private fun AidenBotCapabilityCatalog.findModel(providerId: String, modelId: String): AidenBotModelOption? =
    providers.firstOrNull { it.id == providerId }?.models?.firstOrNull { it.id == modelId }

private fun AidenBotCapabilityCatalog.hasUsableImageModel(): Boolean =
    providers.any { provider -> provider.available && provider.models.any { it.available && it.supportsImages == true } }

/** Providers filtered to image-capable models for the Photos/Vision picker. */
fun aidenBotVisionModelPickerProviders(catalog: AidenBotCapabilityCatalog): List<AidenModelPickerProvider> =
    aidenBotModelPickerProviders(catalog).mapNotNull { provider ->
        val visionModels = provider.models.filter { sbtbiswas.AidenOnTheGo.features.shared.AidenModelCapability.VISION in it.capabilities }
        if (visionModels.isEmpty()) null else provider.copy(models = visionModels)
    }

/** Everything on the Advanced page: the model, companion Photos model, and what the Bot can use. */
data class AidenBotAdvancedDraft(
    val usesFullAccess: Boolean,
    val customAccess: AidenBotCustomAccessDraft,
    val visionProviderID: String? = null,
    val visionModelID: String? = null
) {
    companion object {
        private fun suggestedVisionSelection(
            catalog: AidenBotCapabilityCatalog,
            primary: AidenBotCustomAccessDraft
        ): AidenBotModelSelection? {
            if (catalog.findModel(primary.providerID, primary.modelID)?.supportsImages != false) return null
            val preferred = catalog.providers.firstOrNull { provider ->
                provider.id == primary.providerID && provider.available &&
                    provider.models.any { it.available && it.supportsImages == true }
            } ?: catalog.providers.firstOrNull { provider ->
                provider.available && provider.models.any { it.available && it.supportsImages == true }
            }
            val model = preferred?.models?.firstOrNull { it.available && it.supportsImages == true } ?: return null
            return AidenBotModelSelection(providerId = preferred.id, modelId = model.id)
        }

        fun fromDetail(detail: AidenBotDetail, catalog: AidenBotCapabilityCatalog): AidenBotAdvancedDraft? {
            val custom = AidenBotCustomAccessDraft.fromAccess(detail.access, catalog) ?: return null
            detail.modelSelection?.let { saved ->
                if (catalog.providers.firstOrNull { it.id == saved.providerId }?.models?.any { it.id == saved.modelId } == true) {
                    custom.providerID = saved.providerId
                    custom.modelID = saved.modelId
                }
            }
            val vision = detail.visionModelSelection ?: suggestedVisionSelection(catalog, custom)
            return AidenBotAdvancedDraft(
                usesFullAccess = detail.access.accessMode == AidenBotAccessMode.FULL,
                customAccess = custom,
                visionProviderID = vision?.providerId,
                visionModelID = vision?.modelId
            )
        }
    }

    /** Whether this primary model needs a companion Photos model. */
    fun photoModelNeed(catalog: AidenBotCapabilityCatalog): AidenBotPhotoModelNeed {
        if (catalog.findModel(customAccess.providerID, customAccess.modelID)?.supportsImages != false) {
            return AidenBotPhotoModelNeed.NONE
        }
        return if (catalog.hasUsableImageModel()) AidenBotPhotoModelNeed.CHOOSE else AidenBotPhotoModelNeed.UNAVAILABLE
    }

    /** Validated companion vision model selection, or null when the primary model handles images (or none exist). */
    fun visionSelection(catalog: AidenBotCapabilityCatalog): AidenBotModelSelection? {
        if (catalog.findModel(customAccess.providerID, customAccess.modelID)?.supportsImages != false) return null
        if (!catalog.hasUsableImageModel()) return null
        val pid = visionProviderID ?: throw AidenBotContractException.InvalidCombination("image-capable companion model")
        val mid = visionModelID ?: throw AidenBotContractException.InvalidCombination("image-capable companion model")
        val provider = catalog.providers.firstOrNull { it.id == pid && it.available }
            ?: throw AidenBotContractException.InvalidCombination("image-capable companion model")
        val model = provider.models.firstOrNull { it.id == mid && it.available && it.supportsImages == true }
            ?: throw AidenBotContractException.InvalidCombination("image-capable companion model")
        return AidenBotModelSelection(providerId = provider.id, modelId = model.id)
    }

    /** Picks the primary model and reconciles the companion Photos model. */
    fun withModel(providerID: String, modelID: String, catalog: AidenBotCapabilityCatalog): AidenBotAdvancedDraft {
        val nextCustom = customAccess.copy(providerID = providerID, modelID = modelID)
        if (catalog.findModel(providerID, modelID)?.supportsImages != false) {
            return copy(customAccess = nextCustom, visionProviderID = null, visionModelID = null)
        }
        val currentVisionValid = visionProviderID != null && visionModelID != null &&
            catalog.containsAvailable(visionProviderID, visionModelID) &&
            catalog.findModel(visionProviderID, visionModelID)?.supportsImages == true
        if (currentVisionValid) return copy(customAccess = nextCustom)
        val suggested = suggestedVisionSelection(catalog, nextCustom)
        return copy(
            customAccess = nextCustom,
            visionProviderID = suggested?.providerId,
            visionModelID = suggested?.modelId
        )
    }

    /** Picks the companion Photos model if available and image-capable. */
    fun withVisionModel(providerID: String, modelID: String, catalog: AidenBotCapabilityCatalog): AidenBotAdvancedDraft {
        val provider = catalog.providers.firstOrNull { it.id == providerID && it.available } ?: return this
        if (provider.models.none { it.id == modelID && it.available && it.supportsImages == true }) return this
        return copy(visionProviderID = providerID, visionModelID = modelID)
    }

    /** The first model the Mac can run right now. */
    fun withRecommendedModel(catalog: AidenBotCapabilityCatalog): AidenBotAdvancedDraft {
        val recommended = AidenBotCustomAccessDraft.fromCatalog(catalog) ?: return this
        return withModel(recommended.providerID, recommended.modelID, catalog)
    }

    fun accessUpdate(catalog: AidenBotCapabilityCatalog): AidenBotAccessUpdate =
        aidenBotAccessUpdate(usesFullAccess, customAccess, catalog)

    fun changesAccess(bot: AidenBotDetail, catalog: AidenBotCapabilityCatalog): Boolean {
        val next = accessUpdate(catalog)
        val accessChanged = when (next.accessMode) {
            AidenBotAccessMode.FULL -> bot.access.accessMode != AidenBotAccessMode.FULL ||
                bot.modelSelection?.providerId != next.providerId || bot.modelSelection?.modelId != next.modelId
            AidenBotAccessMode.CUSTOM -> bot.access.accessMode != AidenBotAccessMode.CUSTOM || bot.access.custom != next.custom
        }
        if (accessChanged) return true
        val nextVision = visionSelection(catalog)
        return nextVision != bot.visionModelSelection && (nextVision != null || bot.visionModelSelection != null)
    }

    fun isSaveable(catalog: AidenBotCapabilityCatalog): Boolean =
        try {
            accessUpdate(catalog)
            visionSelection(catalog)
            true
        } catch (_: Exception) {
            false
        }
}

/**
 * The Bot as it will be once [this] draft saves (R15): the model and access show at once, until
 * the Mac's own Bot replaces it. A Bot that needed a model doesn't any more.
 */
fun AidenBotAdvancedDraft.optimistic(bot: AidenBotDetail, catalog: AidenBotCapabilityCatalog): AidenBotDetail {
    val update = accessUpdate(catalog)
    val resolvedVision = try { visionSelection(catalog) } catch (_: Exception) { null }
    return bot.copy(
        access = bot.access.copy(accessMode = update.accessMode, custom = update.custom),
        modelSelection = AidenBotModelSelection(customAccess.providerID, customAccess.modelID),
        visionModelSelection = resolvedVision,
        sessionState = if (bot.sessionState == AidenBotSessionState.NEEDS_MODEL) AidenBotSessionState.IDLE else bot.sessionState
    )
}

/**
 * Advanced's Save, applied at once (R15): [show] gets the optimistic Bot now, and the save runs
 * on [host] (outliving the sheet), waiting for the connection and bounded. The Mac's Bot then
 * replaces it through [settled]; a failure puts back what was there, unless something newer
 * replaced it, and says why through [failed]. Only the Mac's Bot is kept on disk: the
 * optimistic one and a rollback are shown, never written.
 */
fun aidenBotSaveAdvancedOptimistically(
    host: AidenBotSaveHost,
    bot: AidenBotDetail,
    draft: AidenBotAdvancedDraft,
    catalog: AidenBotCapabilityCatalog,
    show: (AidenBotDetail) -> Unit,
    settled: (AidenBotDetail) -> Unit,
    failed: (AidenBotChatActivityFailure) -> Unit
) {
    if (!draft.changesAccess(bot, catalog)) {
        show(bot)
        return
    }
    val optimistic = draft.optimistic(bot, catalog)
    host.show(optimistic)
    show(optimistic)
    host.launch {
        try {
            val saved = aidenBotHeldRequest(host.waitForConnection) { aidenBotSaveAdvanced(host.connected(), bot, draft, catalog) }
            host.cache(saved)
            settled(saved)
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            if (host.cached(bot.id)?.let { it == optimistic } != false) host.show(bot)
            settled(bot)
            failed(aidenBotSaveFailure(error))
        }
    }
}

/** Saves an Advanced draft's access and returns the fresh Bot. */
suspend fun aidenBotSaveAdvanced(
    client: AidenRemoteClient,
    bot: AidenBotDetail,
    draft: AidenBotAdvancedDraft,
    catalog: AidenBotCapabilityCatalog
): AidenBotDetail {
    var current = bot
    if (draft.changesAccess(bot, catalog)) {
        client.updateBotAccess(current.id, current.access.revision, draft.accessUpdate(catalog))
        current = client.bot(current.id)
    }
    return current
}

enum class AidenBotAccessChoice(@param:StringRes val label: Int) {
    FULL(R.string.bot_access_choice_full),
    CUSTOM(R.string.bot_access_choice_custom)
}

/** Connected choice between Full and Custom access. */
@Composable
fun AidenBotAccessChoiceSelector(
    usesFullAccess: Boolean,
    onUsesFullAccessChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier
) {
    val labels = AidenBotAccessChoice.entries.associateWith { stringResource(it.label) }
    AidenSegmentedPillRow(
        options = AidenBotAccessChoice.entries,
        selected = if (usesFullAccess) AidenBotAccessChoice.FULL else AidenBotAccessChoice.CUSTOM,
        onSelect = { onUsesFullAccessChange(it == AidenBotAccessChoice.FULL) },
        label = { labels.getValue(it) },
        modifier = modifier
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenBotAdvancedSheet(
    bot: AidenBotDetail,
    client: AidenRemoteClient?,
    onDismiss: () -> Unit,
    onSaved: (AidenBotDetail) -> Unit,
    /** Chat activity needs the Mac's `bot-activity-v1` and the phone's grant: see [aidenBotShowsChatActivity]. */
    chatActivityAvailable: Boolean = false,
    /** What Chat activity saves with; the row is offered only when this is set too. */
    chatActivityHost: AidenBotChatActivityHost? = null,
    /** The newest Bot after Chat activity picks: once when Advanced closes, or at once for a pick that finishes later. */
    onChatActivitySaved: (AidenBotDetail) -> Unit = {},
    /**
     * Where Save runs (R15). With it, Save applies at once: [onSaved] gets the optimistic Bot and
     * the sheet's caller closes it; the Mac's Bot (or, after a failure, the Bot as it was) follows
     * through [onSaveSettled], and a failure is said through [onSaveFailed].
     */
    saveHost: AidenBotSaveHost? = null,
    onSaveSettled: (AidenBotDetail) -> Unit = {},
    onSaveFailed: (String) -> Unit = {},
    messagingCoordinator: sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator? = null
) {
    val palette = AidenTheme.palette
    val resources = LocalResources.current
    val scope = rememberCoroutineScope()
    // A Chat activity save moves the Bot's revision; Advanced's own Save uses the newest.
    var latestBot by remember(bot.id) { mutableStateOf(bot) }
    var chatActivityController by remember(bot.id) { mutableStateOf<AidenBotChatActivityController?>(null) }
    var showingChatActivity by remember(bot.id) { mutableStateOf(false) }
    val currentOnChatActivitySaved by rememberUpdatedState(onChatActivitySaved)
    val reporter = remember(bot.id) { AidenBotChatActivityReporter { currentOnChatActivitySaved(it) } }
    // The screens behind hear about picks when Advanced goes away, however it goes.
    DisposableEffect(reporter) { onDispose { reporter.close() } }
    val close = {
        reporter.close()
        onDismiss()
    }
    val showsChatActivityRow = chatActivityAvailable && chatActivityHost != null
    var catalog by remember { mutableStateOf<AidenBotCapabilityCatalog?>(null) }
    var draft by remember { mutableStateOf<AidenBotAdvancedDraft?>(null) }
    var baselineDraft by remember { mutableStateOf<AidenBotAdvancedDraft?>(null) }
    var confirmingDiscard by remember { mutableStateOf(false) }
    var loadError by remember { mutableStateOf<String?>(null) }
    var saveError by remember { mutableStateOf<String?>(null) }
    var isSaving by remember { mutableStateOf(false) }

    val isDirty = remember(draft, baselineDraft, catalog, latestBot) {
        val currentDraft = draft ?: return@remember false
        val base = baselineDraft ?: return@remember false
        if (currentDraft != base) return@remember true
        val cat = catalog ?: return@remember false
        try {
            currentDraft.changesAccess(latestBot, cat)
        } catch (_: Exception) {
            false
        }
    }
    val requestClose = {
        if (isDirty && !isSaving) {
            confirmingDiscard = true
        } else {
            close()
        }
    }

    // While the Mac connects, the sections show their placeholders; they fill in once it does (R15).
    LaunchedEffect(bot.id, client) {
        val cl = client ?: return@LaunchedEffect
        loadError = null
        try {
            val cat = cl.botCapabilityCatalog(bot.id)
            catalog = cat
            val initial = AidenBotAdvancedDraft.fromDetail(bot, cat)
            draft = initial
            baselineDraft = initial
            if (initial == null) loadError = resources.getString(R.string.bot_advanced_needs_model)
        } catch (error: CancellationException) {
            throw error
        } catch (_: Exception) {
            loadError = resources.getString(R.string.bot_advanced_load_failed)
        }
    }

    Dialog(onDismissRequest = requestClose, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        BackHandler(enabled = isDirty && !isSaving) { confirmingDiscard = true }
        Scaffold(
            containerColor = palette.canvas,
            topBar = {
                TopAppBar(
                    title = { Text(stringResource(R.string.bot_advanced_title), fontWeight = FontWeight.SemiBold) },
                    navigationIcon = {
                        IconButton(onClick = requestClose) {
                            Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = stringResource(R.string.action_back), tint = palette.foreground)
                        }
                    },
                    actions = {
                        val cat = catalog
                        val current = draft
                        AidenPrimaryButton(
                            text = if (isSaving) stringResource(R.string.action_saving) else stringResource(R.string.action_save),
                            enabled = !isSaving && isDirty && cat != null && current != null && current.isSaveable(cat),
                            onClick = {
                                if (cat == null || current == null) return@AidenPrimaryButton
                                val host = saveHost
                                if (host != null) {
                                    // The screen behind gets this Bot, which already holds any Chat activity pick.
                                    reporter.settle()
                                    aidenBotSaveAdvancedOptimistically(
                                        host, latestBot, current, cat,
                                        show = onSaved,
                                        settled = onSaveSettled,
                                        failed = { onSaveFailed(resources.getString(aidenBotSaveFailureText(it))) }
                                    )
                                    return@AidenPrimaryButton
                                }
                                val cl = client ?: return@AidenPrimaryButton
                                scope.launch {
                                    isSaving = true
                                    saveError = null
                                    try {
                                        val saved = aidenBotSaveAdvanced(cl, latestBot, current, cat)
                                        // The screen behind gets this Bot, which already holds any Chat activity pick.
                                        reporter.settle()
                                        onSaved(saved)
                                    } catch (error: CancellationException) {
                                        throw error
                                    } catch (_: Exception) {
                                        saveError = resources.getString(R.string.bot_save_failed)
                                    } finally {
                                        isSaving = false
                                    }
                                }
                            },
                            modifier = Modifier.padding(end = 12.dp)
                        )
                    },
                    colors = TopAppBarDefaults.topAppBarColors(containerColor = palette.canvas, titleContentColor = palette.foreground)
                )
            }
        ) { padding ->
            val cat = catalog
            val current = draft
            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .padding(padding)
                    .aidenReadableWidth()
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = AidenUi.ScreenGutter, vertical = 12.dp),
                verticalArrangement = Arrangement.spacedBy(AidenUi.SectionGap)
            ) {
                when {
                    loadError != null -> Text(loadError.orEmpty(), color = palette.secondary)
                    cat == null || current == null -> AidenBotAdvancedPlaceholder(stringResource(R.string.bot_advanced_loading))
                    else -> {
                        AidenBotAdvancedSection(title = stringResource(R.string.bot_advanced_model)) {
                            AidenModelPickerField(
                                title = stringResource(R.string.bot_advanced_model),
                                providers = remember(cat) { aidenBotModelPickerProviders(cat) },
                                selection = AidenModelRoute(current.customAccess.providerID, current.customAccess.modelID),
                                onSelect = { entry ->
                                    draft = current.withModel(entry.route.providerId, entry.route.modelId, cat)
                                }
                            )
                            when (current.photoModelNeed(cat)) {
                                AidenBotPhotoModelNeed.NONE -> Unit
                                AidenBotPhotoModelNeed.UNAVAILABLE -> Text(
                                    text = stringResource(R.string.bot_advanced_photos_unavailable),
                                    style = MaterialTheme.typography.bodySmall,
                                    color = palette.secondary,
                                    modifier = Modifier.padding(horizontal = 4.dp)
                                )
                                AidenBotPhotoModelNeed.CHOOSE -> {
                                    val visionProviders = remember(cat) { aidenBotVisionModelPickerProviders(cat) }
                                    val visionSelection = current.visionProviderID?.let { pid ->
                                        current.visionModelID?.let { mid -> AidenModelRoute(pid, mid) }
                                    }
                                    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                                        Text(
                                            text = stringResource(R.string.bot_advanced_photos_model),
                                            style = MaterialTheme.typography.labelMedium,
                                            color = palette.secondary,
                                            modifier = Modifier.padding(horizontal = 4.dp)
                                        )
                                        AidenModelPickerField(
                                            title = stringResource(R.string.bot_advanced_photos_model),
                                            providers = visionProviders,
                                            selection = visionSelection,
                                            onSelect = { entry ->
                                                draft = current.withVisionModel(entry.route.providerId, entry.route.modelId, cat)
                                            }
                                        )
                                    }
                                }
                            }
                            TextButton(onClick = { draft = current.withRecommendedModel(cat) }) {
                                Text(stringResource(R.string.bot_advanced_use_recommended), color = palette.accent)
                            }
                        }

                        AidenBotAdvancedSection(
                            title = stringResource(R.string.bot_advanced_access),
                            footer = if (current.usesFullAccess)
                                stringResource(R.string.bot_advanced_access_full_footer)
                            else
                                stringResource(R.string.bot_advanced_access_custom_footer)
                        ) {
                            AidenBotAccessChoiceSelector(
                                usesFullAccess = current.usesFullAccess,
                                onUsesFullAccessChange = { draft = current.copy(usesFullAccess = it) }
                            )
                            if (current.usesFullAccess && messagingCoordinator?.installationStore?.activeInstallation?.offersBotUx == true) {
                                // Revision 61: turn one tool off without picking everything else.
                                AidenBotDisableToolMenu(cat) { tool -> draft = current.disabling(tool, cat) }
                            }
                            AnimatedVisibility(visible = !current.usesFullAccess) {
                                AidenBotCustomAccessSections(
                                    catalog = cat,
                                    draft = current.customAccess,
                                    onChange = { draft = current.copy(customAccess = it) }
                                )
                            }
                        }
                    }
                }

                if (messagingCoordinator != null) {
                    AidenBotMessagingSection(messagingCoordinator, latestBot,
                        locked = cat != null && current != null && current.changesAccess(latestBot, cat)) { saved ->
                        latestBot = saved
                        reporter.saved(saved)
                    }
                }

                // Chat activity opens from the cached Bot: it doesn't wait for the catalog, a
                // connection, or a clean Advanced form, so it stays reachable offline.
                if (showsChatActivityRow) {
                    AidenConnectedColumn {
                        AidenGroupCard(
                            index = 0,
                            count = 1,
                            onClick = {
                                chatActivityController = chatActivityHost.controller(latestBot) { saved ->
                                    latestBot = saved
                                    reporter.saved(saved)
                                }
                                showingChatActivity = true
                            }
                        ) {
                            Text(stringResource(R.string.bot_chat_activity_title), color = palette.foreground, modifier = Modifier.weight(1f))
                            Text(aidenBotChatActivitySummary(latestBot.chatActivity), color = palette.secondary, style = MaterialTheme.typography.bodyMedium)
                            Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null, tint = palette.secondary)
                        }
                    }
                }

                saveError?.let { Text(it, color = aidenBotErrorTextColor(), style = MaterialTheme.typography.bodySmall) }
            }
        }
    }

    if (confirmingDiscard) {
        AlertDialog(
            onDismissRequest = { confirmingDiscard = false },
            title = { Text(stringResource(R.string.bot_advanced_discard_title)) },
            text = { Text(stringResource(R.string.bot_advanced_discard_body)) },
            confirmButton = {
                AidenDialogConfirmButton(
                    text = stringResource(R.string.bot_advanced_discard_confirm),
                    destructive = true,
                    onClick = {
                        confirmingDiscard = false
                        close()
                    }
                )
            },
            dismissButton = {
                AidenDialogDismissButton(
                    text = stringResource(R.string.bot_advanced_keep_editing),
                    onClick = { confirmingDiscard = false }
                )
            },
            shape = AidenShape.Dialog,
            containerColor = palette.raised
        )
    }

    val controller = chatActivityController
    if (showsChatActivityRow && showingChatActivity && controller != null) {
        // The host lets go of this page's listener when it closes (once a running save has reported).
        DisposableEffect(controller) { onDispose { chatActivityHost.release(latestBot.id, controller) } }
        AidenBotChatActivityDialog(
            botName = latestBot.name,
            controller = controller,
            launch = chatActivityHost.launch,
            onDismiss = { showingChatActivity = false }
        )
    }
}

/**
 * Model and Access placeholders while the capability catalog arrives, sized like the real
 * sections (label, picker and its "Use recommended" button; label, the access choice and its
 * footer) so the page doesn't jump when they land.
 */
@Composable
private fun AidenBotAdvancedPlaceholder(loadingDescription: String) {
    Column(
        verticalArrangement = Arrangement.spacedBy(AidenUi.SectionGap),
        modifier = Modifier.clearAndSetSemantics { contentDescription = loadingDescription }
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            AidenSkeletonBlock(width = 96.dp, height = 12.dp)
            AidenSkeletonBlock(height = 56.dp, shape = MaterialTheme.shapes.large)
            AidenSkeletonBlock(width = 160.dp, height = 40.dp, shape = MaterialTheme.shapes.large)
        }
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            AidenSkeletonBlock(width = 96.dp, height = 12.dp)
            AidenSkeletonBlock(height = 48.dp, shape = MaterialTheme.shapes.extraLarge)
            AidenSkeletonBlock(height = 32.dp)
        }
    }
}

@Composable
private fun AidenBotAdvancedSection(
    title: String,
    footer: String? = null,
    content: @Composable ColumnScope.() -> Unit
) {
    val palette = AidenTheme.palette
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(title, style = MaterialTheme.typography.labelLarge, color = palette.secondary, modifier = Modifier.padding(horizontal = 4.dp))
        content()
        footer?.let {
            Text(it, style = MaterialTheme.typography.bodySmall, color = palette.secondary, modifier = Modifier.padding(horizontal = 4.dp))
        }
    }
}

/** The Custom choices, shown once: folders, terminal, and connected apps. */
@Composable
private fun AidenBotCustomAccessSections(
    catalog: AidenBotCapabilityCatalog,
    draft: AidenBotCustomAccessDraft,
    onChange: (AidenBotCustomAccessDraft) -> Unit
) {
    val palette = AidenTheme.palette
    Column(Modifier.padding(top = 12.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
        val folders = catalog.fileScopes.filter { it.available || draft.fileScopeIDs.contains(it.id) }
        if (folders.isNotEmpty()) {
            AidenBotToggleGroup(
                title = stringResource(R.string.bot_advanced_folders),
                items = folders.map { it.id to it.label },
                checked = draft.fileScopeIDs,
                onToggle = { id, on -> onChange(draft.copy(fileScopeIDs = if (on) draft.fileScopeIDs + id else draft.fileScopeIDs - id)) }
            )
        }
        AidenConnectedColumn {
            AidenGroupCard(
                index = 0,
                count = 1,
                role = Role.Switch,
                enabled = catalog.shellAvailable,
                onClick = { onChange(draft.copy(shellEnabled = !draft.shellEnabled)) }
            ) {
                Text(stringResource(R.string.bot_advanced_run_commands), color = palette.foreground, modifier = Modifier.weight(1f))
                Switch(
                    checked = draft.shellEnabled,
                    onCheckedChange = null,
                    enabled = catalog.shellAvailable,
                    colors = aidenSwitchColors()
                )
            }
        }
        val apps = catalog.connections.filter { it.available || draft.connectionIDs.contains(it.id) }
        if (apps.isNotEmpty()) {
            AidenBotToggleGroup(
                title = stringResource(R.string.bot_advanced_connected_apps),
                items = apps.map { it.id to it.label },
                checked = draft.connectionIDs,
                onToggle = { id, on -> onChange(draft.copy(connectionIDs = if (on) draft.connectionIDs + id else draft.connectionIDs - id)) }
            )
        }
        val skills = catalog.skills.filter { (catalog.skillsEnabled && it.available) || draft.skillIDs.contains(it.id) }
        if (skills.isNotEmpty()) {
            AidenBotToggleGroup(
                title = stringResource(R.string.bot_advanced_skills),
                items = skills.map { skill ->
                    val usable = catalog.skillsEnabled && skill.available
                    val label = if (usable) skill.label else stringResource(R.string.bot_advanced_option_unavailable, skill.label)
                    skill.id to label
                },
                checked = draft.skillIDs,
                onToggle = { id, on ->
                    val skill = skills.firstOrNull { it.id == id }
                    val usable = skill != null && catalog.skillsEnabled && skill.available
                    if (skill != null && (usable || !on)) {
                        onChange(draft.copy(skillIDs = if (on) draft.skillIDs + id else draft.skillIDs - id))
                    }
                }
            )
        }
        val other = catalog.otherCapabilities.filter {
            it.available || draft.otherCapabilityIDs.contains(it.id) || it.label == "Schedules"
        }
        if (other.isNotEmpty()) {
            AidenBotToggleGroup(
                title = stringResource(R.string.bot_advanced_other),
                items = other.map { option ->
                    val label = when {
                        option.available -> option.label
                        option.label == "Schedules" -> stringResource(R.string.bot_advanced_schedules_turn_on, option.label)
                        else -> stringResource(R.string.bot_advanced_option_unavailable, option.label)
                    }
                    option.id to label
                },
                checked = draft.otherCapabilityIDs,
                onToggle = { id, on ->
                    val option = other.firstOrNull { it.id == id }
                    if (option != null && (option.available || !on)) {
                        onChange(draft.copy(otherCapabilityIDs = if (on) draft.otherCapabilityIDs + id else draft.otherCapabilityIDs - id))
                    }
                }
            )
        }
    }
}

@Composable
private fun AidenBotToggleGroup(
    title: String,
    items: List<Pair<String, String>>,
    checked: Set<String>,
    onToggle: (String, Boolean) -> Unit
) {
    val palette = AidenTheme.palette
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text(title, style = MaterialTheme.typography.labelMedium, color = palette.secondary, modifier = Modifier.padding(horizontal = 4.dp))
        AidenConnectedColumn {
            items.forEachIndexed { index, (id, label) ->
                val on = checked.contains(id)
                AidenGroupCard(index = index, count = items.size, role = Role.Checkbox, onClick = { onToggle(id, !on) }) {
                    Text(label, color = palette.foreground, modifier = Modifier.weight(1f))
                    Checkbox(checked = on, onCheckedChange = null, colors = aidenCheckboxColors())
                }
            }
        }
    }
}
