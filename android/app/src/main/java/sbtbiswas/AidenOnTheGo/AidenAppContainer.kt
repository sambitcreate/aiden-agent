package sbtbiswas.AidenOnTheGo

import android.content.Context
import java.util.UUID
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.auth.AndroidAidenSecureStore
import sbtbiswas.AidenOnTheGo.config.AidenAppearanceMode
import sbtbiswas.AidenOnTheGo.config.AidenAppearanceStore
import sbtbiswas.AidenOnTheGo.config.AidenVoiceInputStore
import sbtbiswas.AidenOnTheGo.features.demo.AidenDemoSession
import sbtbiswas.AidenOnTheGo.features.remote.AidenHostRegistry
import sbtbiswas.AidenOnTheGo.features.remote.AidenHostSummaryState
import sbtbiswas.AidenOnTheGo.features.remote.AidenPairingIdentity
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.features.remote.pairing
import sbtbiswas.AidenOnTheGo.features.shell.AidenUnifiedInboxState
import sbtbiswas.AidenOnTheGo.features.shell.AidenUnifiedInboxStore
import sbtbiswas.AidenOnTheGo.features.settings.AidenApprovalSettingsController
import sbtbiswas.AidenOnTheGo.features.settings.AidenMemorySettingsController
import sbtbiswas.AidenOnTheGo.features.settings.AidenRemoteClientApprovalSettings
import sbtbiswas.AidenOnTheGo.features.settings.AidenRemoteClientSettings
import sbtbiswas.AidenOnTheGo.features.settings.AidenSettingsStore
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPromptCopy
import sbtbiswas.AidenOnTheGo.intents.AidenIntentBotRecord
import sbtbiswas.AidenOnTheGo.intents.AidenIntentCatalogStore
import sbtbiswas.AidenOnTheGo.intents.AidenIntentChatRecord
import sbtbiswas.AidenOnTheGo.intents.AidenIntentInstallationRecord
import sbtbiswas.AidenOnTheGo.intents.AidenIntentWorkspaceRecord
import sbtbiswas.AidenOnTheGo.intents.AidenLauncherShortcutPlanner
import sbtbiswas.AidenOnTheGo.intents.AidenLauncherShortcutSpec
import sbtbiswas.AidenOnTheGo.intents.AidenLauncherShortcuts
import sbtbiswas.AidenOnTheGo.models.AidenAppNavigationV3Store
import sbtbiswas.AidenOnTheGo.models.AidenApprovalDecision
import sbtbiswas.AidenOnTheGo.models.AidenBotAttention
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionState
import sbtbiswas.AidenOnTheGo.models.AidenChatRowState
import sbtbiswas.AidenOnTheGo.models.AidenDrawerPinsStore
import sbtbiswas.AidenOnTheGo.models.AidenMachinePreferencesStore
import sbtbiswas.AidenOnTheGo.models.AidenNoWorkspace
import sbtbiswas.AidenOnTheGo.models.AidenQuestionAnswer
import sbtbiswas.AidenOnTheGo.models.AidenQuestionRespondRequest
import sbtbiswas.AidenOnTheGo.models.AidenRecentSearchesStore
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxHostInput
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.networking.AidenConnectivityNetworkAvailability
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.notifications.AidenActiveRunService
import sbtbiswas.AidenOnTheGo.notifications.AidenNotificationAction
import sbtbiswas.AidenOnTheGo.notifications.AidenNotificationActionDispatcher
import sbtbiswas.AidenOnTheGo.notifications.AidenNotificationActionResult
import sbtbiswas.AidenOnTheGo.notifications.AidenNotificationPreferences
import sbtbiswas.AidenOnTheGo.notifications.AidenNotificationPreferencesStore
import sbtbiswas.AidenOnTheGo.notifications.AidenRemoteLiveNotificationManager
import sbtbiswas.AidenOnTheGo.widgets.AidenWidgetSnapshot
import sbtbiswas.AidenOnTheGo.widgets.AidenWidgetSnapshotStore
import sbtbiswas.AidenOnTheGo.widgets.AidenWidgets
import sbtbiswas.AidenOnTheGo.persistence.AidenChatCache
import sbtbiswas.AidenOnTheGo.persistence.AidenChatDraftStore
import sbtbiswas.AidenOnTheGo.persistence.AidenInstallationStore
import sbtbiswas.AidenOnTheGo.persistence.AidenProductNavigationStore
import sbtbiswas.AidenOnTheGo.persistence.AidenSettingsCache
import java.io.File

/**
 * Process-lifetime graph of stores and the Remote coordinator. Activities are
 * recreated on rotation, theme, and locale changes; building these per
 * Activity leaked a coordinator (with its never-cancelled scope, collectors,
 * and pinned OkHttp client) on every recreation.
 */
class AidenAppContainer(
    context: Context,
    val demoSession: AidenDemoSession? = null,
    sharedNetworkAvailability: AidenConnectivityNetworkAvailability? = null
) {
    private val appContext = context.applicationContext
    private val filesDir = if (demoSession != null) {
        File(appContext.filesDir, "aiden-demo-root-${demoSession.scenario.wireValue}")
    } else {
        appContext.filesDir
    }

    val installationStore = demoSession?.ephemeralInstallationStore(appContext.filesDir)
        ?: AidenInstallationStore(filesDir, AndroidAidenSecureStore(appContext))
    val chatCache = AidenChatCache(filesDir)
    val draftStore = AidenChatDraftStore(filesDir)
    val navigationStore = AidenProductNavigationStore(filesDir)
    val appearanceStore = AidenAppearanceStore(filesDir).apply {
        demoSession?.theme?.let { theme ->
            updateMode(if (theme.isDark) AidenAppearanceMode.DARK else AidenAppearanceMode.LIGHT)
        }
    }
    val voiceInputStore = AidenVoiceInputStore(
        context = appContext,
        prefsName = demoSession?.let { "aiden_demo_voice_input_${it.scenario.wireValue}" }
            ?: AidenVoiceInputStore.PREFS_NAME
    )
    val intentCatalogStore: AidenIntentCatalogStore? =
        if (demoSession == null) AidenIntentCatalogStore(appContext) else null
    val notificationPreferencesStore = AidenNotificationPreferencesStore(filesDir)
    val liveNotificationManager = AidenRemoteLiveNotificationManager(appContext) {
        notificationPreferencesStore.preferences.value
    }
    val widgetSnapshotStore: AidenWidgetSnapshotStore? =
        if (demoSession == null) AidenWidgetSnapshotStore(filesDir) else null
    val networkAvailability = sharedNetworkAvailability ?: AidenConnectivityNetworkAvailability(appContext)
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main)
    val coordinator = AidenRemoteCoordinator(
        installationStore = installationStore,
        storageDir = filesDir,
        chatCache = chatCache,
        draftStore = draftStore,
        navigationStore = navigationStore,
        intentCatalogStore = intentCatalogStore,
        httpClientProvider = demoSession?.let { session -> { session.httpClient } },
        scope = scope,
        botOutboxDir = if (demoSession != null) File(filesDir, "bot_outbox") else appContext.noBackupFilesDir,
        visualDocumentDir = File(appContext.cacheDir, if (demoSession != null) "demo_visual_documents" else "visual_documents"),
        browserRecordingDir = File(appContext.cacheDir, if (demoSession != null) "demo_browser_recordings" else "browser_recordings")
    )
    private val settingsCache = AidenSettingsCache(File(filesDir, "settings_cache"))
    val settingsStore = AidenSettingsStore(settingsCache, scope)
    val approvalSettings = AidenApprovalSettingsController(scope)
    val memorySettings = AidenMemorySettingsController(
        saveScope = scope,
        onSaved = { settingsStore.refresh() }
    )
    val machinePreferencesStore = AidenMachinePreferencesStore(filesDir)
    val drawerPinsStore = AidenDrawerPinsStore(filesDir)
    val navigationV3Store = AidenAppNavigationV3Store(filesDir)
    val recentSearchesStore = AidenRecentSearchesStore(filesDir)
    val hostRegistry = AidenHostRegistry(
        installationStore = installationStore,
        scope = scope,
        httpClientProvider = demoSession?.let { session -> { session.httpClient } },
        readSnapshotCache = coordinator.readSnapshotCache
    )
    val unifiedInboxStore = AidenUnifiedInboxStore(
        scope = scope,
        inboxPromptCopy = AidenInboxPromptCopy.fromResources(appContext.resources),
        onPromptAnswered = { key -> hostRegistry.refresh(key.instanceId) }
    )
    private var notificationActionHandler: (suspend (AidenNotificationAction) -> AidenNotificationActionResult)? = null

    init {
        // Settings follows the active client; its cache is dropped with the pairing.
        scope.launch {
            coordinator.client.collect { client ->
                settingsStore.bind(installationStore.activeInstallation?.instanceId, client?.let(::AidenRemoteClientSettings))
                approvalSettings.bind(client?.let(::AidenRemoteClientApprovalSettings))
            }
        }
        scope.launch(Dispatchers.IO) {
            installationStore.installations.collect { installations ->
                settingsCache.retainOnly(installations.mapTo(HashSet()) { it.instanceId })
            }
        }
        // Keep the unified Inbox fed from every paired computer's live connection.
        scope.launch {
            combine(hostRegistry.hostStates, machinePreferencesStore.snapshot) { hostStates, preferences ->
                hostStates.map { host ->
                    val saved = preferences.saved(host.instanceId)
                    val machineName = saved?.nameOverride?.trim()?.takeIf { it.isNotEmpty() }
                        ?: host.installation.name
                    AidenUnifiedInboxHostInput(
                        instanceId = host.instanceId,
                        deviceId = host.installation.deviceId,
                        machineName = machineName,
                        isOnline = host.isOnline,
                        chats = host.chats,
                        bots = host.bots,
                        workspaces = host.workspaces,
                        client = hostRegistry.connection(host.instanceId)?.client,
                        supportsPromptSnapshot = host.installation.hasNegotiatedAccess(
                            AidenRemoteCapability.RUNS_PROMPT_SNAPSHOT
                        ),
                        supportsReadState = host.serverInfo?.supportsChatReadState == true,
                        supportsTriage = host.serverInfo?.supportsChatTriage == true &&
                            host.installation.hasNegotiatedAccess(AidenRemoteCapability.CHAT_WRITE),
                        isBlocked = saved?.isHidden == true,
                        installation = host.installation,
                        server = host.serverInfo
                    )
                }
            }.collect { hosts -> unifiedInboxStore.setHosts(hosts) }
        }
        // Every paired computer connects concurrently. Only pairing membership changes start
        // refreshes: metadata/timestamp updates on the installation list must not loop refreshes.
        scope.launch {
            var previousPairings: List<AidenPairingIdentity>? = null
            installationStore.installations
                .map { installations -> installations.map { it.pairing } }
                .distinctUntilChanged()
                .collect { pairings ->
                    val change = aidenPairingMembershipChange(previousPairings, pairings)
                    previousPairings = pairings
                    machinePreferencesStore.retainOnly(change.validInstanceIds)
                    val currentInstallations = installationStore.installations.value
                    scope.launch {
                        drawerPinsStore.pruneRemovedInstallations(currentInstallations)
                    }
                    if (change.isInitial) {
                        if (pairings.isNotEmpty()) hostRegistry.refreshAll()
                    } else {
                        change.addedInstanceIds.forEach { instanceId ->
                            hostRegistry.refresh(instanceId)
                        }
                        if (change.removedInstanceIds.isNotEmpty()) {
                            val removed = change.removedInstanceIds
                            scope.launch {
                                navigationV3Store.update { snapshot ->
                                    removed.fold(snapshot) { current, instanceId ->
                                        current.removingInstance(instanceId)
                                    }
                                }
                            }
                        }
                    }
                }
        }
        if (demoSession == null) {
            registerNotificationActionHandler()
            observeWidgetSnapshot()
            observeLauncherShortcuts()
            observeActiveRuns()
        }
    }

    private fun registerNotificationActionHandler() {
        val handler: suspend (AidenNotificationAction) -> AidenNotificationActionResult = { action ->
            performNotificationAction(action)
        }
        AidenNotificationActionDispatcher.shared.registerSuspendHandler(handler)
        notificationActionHandler = handler
    }

    private suspend fun performNotificationAction(action: AidenNotificationAction): AidenNotificationActionResult {
        val installation = installationStore.installations.value.firstOrNull { it.id == action.instanceId }
            ?: return AidenNotificationActionResult.REJECTED
        val mayAct = when (action) {
            is AidenNotificationAction.Approve,
            is AidenNotificationAction.Deny ->
                installation.hasNegotiatedAccess(AidenRemoteCapability.APPROVAL_RESPOND)
            is AidenNotificationAction.Reply ->
                installation.hasNegotiatedAccess(AidenRemoteCapability.QUESTIONS_RESPOND)
        }
        if (!mayAct) return AidenNotificationActionResult.REJECTED

        val connection = hostRegistry.connection(action.instanceId)
        val existingClient = connection?.takeIf {
            !it.isClosed && it.pairing == installation.pairing && it.installation.pairing == installation.pairing
        }?.client
        if (existingClient != null) {
            return try {
                sendNotificationAction(existingClient, action)
                hostRegistry.refresh(action.instanceId)
                AidenNotificationActionResult.DISPATCHED
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                AidenNotificationActionResult.FAILED
            }
        }

        // Cold start or process death before the host registry finishes connecting:
        // use a short-lived pinned client so Approve, Deny and Reply still reach the Mac.
        val credential = installationStore.getCredential(installation)
            ?: return AidenNotificationActionResult.REJECTED
        val httpClient = try {
            AidenRemoteClient.createOkHttpClient(
                serverSpkiSha256 = installation.serverSpkiSha256,
                trust = installation.pairingTrust,
                endpoint = installation.endpoint
            )
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: Exception) {
            return AidenNotificationActionResult.FAILED
        }
        try {
            val client = AidenRemoteClient(installation, credential, httpClient)
            sendNotificationAction(client, action)
            hostRegistry.refresh(action.instanceId)
            return AidenNotificationActionResult.DISPATCHED
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: Exception) {
            return AidenNotificationActionResult.FAILED
        } finally {
            httpClient.connectionPool.evictAll()
            httpClient.dispatcher.executorService.shutdown()
        }
    }

    private suspend fun sendNotificationAction(client: AidenRemoteClient, action: AidenNotificationAction) {
        when (action) {
            is AidenNotificationAction.Approve ->
                client.respondToApproval(action.approvalId, AidenApprovalDecision.ALLOW)
            is AidenNotificationAction.Deny ->
                client.respondToApproval(action.approvalId, AidenApprovalDecision.DENY)
            is AidenNotificationAction.Reply ->
                client.respondToQuestion(
                    action.promptId,
                    AidenQuestionRespondRequest(
                        cancelled = false,
                        answers = listOf(
                            AidenQuestionAnswer.Custom(questionIndex = 0, answer = action.text)
                        )
                    ),
                    UUID.randomUUID()
                )
        }
    }

    private fun observeWidgetSnapshot() {
        val store = widgetSnapshotStore ?: return
        scope.launch(Dispatchers.IO) {
            combine(
                hostRegistry.hostStates,
                unifiedInboxStore.state,
                notificationPreferencesStore.preferences
            ) { hostStates, inboxState, preferences ->
                Triple(hostStates, inboxState, preferences)
            }
                .map { (hostStates, inboxState, preferences) ->
                    aidenWidgetSnapshotForEquality(hostStates, inboxState, preferences)
                }
                .distinctUntilChanged()
                .collect { projected ->
                    if (projected.pairedComputerCount == 0) {
                        store.clear()
                        AidenLauncherShortcuts.clear(appContext)
                        AidenWidgets.refreshAll(appContext)
                        return@collect
                    }
                    store.save(projected.copy(updatedAtEpochMs = System.currentTimeMillis()))
                    AidenWidgets.refreshAll(appContext)
                }
        }
    }

    private fun observeLauncherShortcuts() {
        val catalogStore = intentCatalogStore ?: return
        scope.launch(Dispatchers.IO) {
            combine(
                hostRegistry.hostStates,
                notificationPreferencesStore.preferences,
                installationStore.activeInstallationId,
                coordinator.archiveStore.workspaceIDsByInstance
            ) { hostStates, preferences, activeId, archived ->
                AidenShortcutInput(hostStates, preferences, activeId, archived)
            }
                .map { input ->
                    val hostStates = input.hostStates
                    if (hostStates.isEmpty()) return@map emptyList<AidenLauncherShortcutSpec>()
                    val installations = hostStates.map { host ->
                        AidenIntentInstallationRecord(host.instanceId, host.installation.name)
                    }
                    val activeInstallationId = input.activeInstallationId
                        ?.takeIf { id -> hostStates.any { it.instanceId == id } }
                    for (host in hostStates) {
                        val workspaces = AidenNoWorkspace.grouped(host.workspaces).map { workspace ->
                            AidenIntentWorkspaceRecord(workspace.id, host.instanceId, workspace.name)
                        }
                        val recentChats = host.chats
                            .sortedByDescending { it.updatedAt }
                            .map { chat ->
                                AidenIntentChatRecord(
                                    id = chat.id,
                                    instanceId = host.instanceId,
                                    title = chat.title,
                                    workspaceId = chat.workspaceId,
                                    updatedAtEpochMs = chat.updatedAt.toEpochMilli()
                                )
                            }
                        val bots = host.bots.map { bot ->
                            AidenIntentBotRecord(
                                id = bot.id,
                                instanceId = host.instanceId,
                                name = bot.name,
                                isFavorite = false,
                                lastActiveAtEpochMs = (bot.lastActiveAt ?: bot.updatedAt).toEpochMilli()
                            )
                        }
                        catalogStore.update(
                            installations = installations,
                            activeInstallationId = activeInstallationId,
                            workspaces = workspaces,
                            forInstanceId = host.instanceId,
                            recentChats = recentChats,
                            bots = bots,
                            archivedWorkspaceIdsByInstance = mapOf(
                                host.instanceId to input.archivedWorkspaceIds[host.instanceId].orEmpty().toList()
                            )
                        )
                    }
                    AidenLauncherShortcutPlanner.plan(
                        catalogStore.load(),
                        redactSensitive = input.preferences.hideSensitiveOnLockScreen,
                        chatFallbackLabel = appContext.getString(R.string.shortcut_fallback_chat),
                        botFallbackLabel = appContext.getString(R.string.shortcut_fallback_bot)
                    )
                }
                .distinctUntilChanged()
                .collect { specs ->
                    AidenLauncherShortcuts.publish(appContext, specs)
                }
        }
    }

    private fun observeActiveRuns() {
        var serviceShown = false
        scope.launch {
            combine(
                hostRegistry.hostStates,
                notificationPreferencesStore.preferences
            ) { hostStates, preferences ->
                hostStates.sumOf { it.activeRunCount.coerceAtLeast(0) } to preferences.liveUpdatesEnabled
            }.distinctUntilChanged().collect { (activeRuns, liveUpdatesEnabled) ->
                if (liveUpdatesEnabled && activeRuns > 0) {
                    AidenActiveRunService.update(appContext, activeRuns = activeRuns)
                    serviceShown = true
                } else if (serviceShown) {
                    AidenActiveRunService.stop(appContext)
                    serviceShown = false
                }
            }
        }
    }

    internal fun close() {
        if (demoSession == null && notificationActionHandler != null) {
            AidenNotificationActionDispatcher.shared.setHandler(null)
            notificationActionHandler = null
        }
        memorySettings.close()
        notificationPreferencesStore.close()
        hostRegistry.close()
        machinePreferencesStore.close()
        unifiedInboxStore.stopReading()
        scope.cancel()
        demoSession?.httpClient?.let { client ->
            client.dispatcher.executorService.shutdown()
            client.connectionPool.evictAll()
        }
    }

    private data class AidenShortcutInput(
        val hostStates: List<AidenHostSummaryState>,
        val preferences: AidenNotificationPreferences,
        val activeInstallationId: String?,
        val archivedWorkspaceIds: Map<String, Set<String>>
    )
}

/**
 * Builds the bounded Home Screen widget snapshot from every paired computer's
 * live summary and the Unified Inbox. Lock-screen privacy wins: when sensitive
 * details are hidden, titles, details and the top-chat link are omitted from
 * the snapshot itself as well as flagged for the widget renderer.
 */
fun buildAidenWidgetSnapshot(
    hostStates: List<AidenHostSummaryState>,
    inboxState: AidenUnifiedInboxState? = null,
    preferences: AidenNotificationPreferences = AidenNotificationPreferences(),
    nowEpochMs: Long = System.currentTimeMillis()
): AidenWidgetSnapshot {
    val redact = preferences.hideSensitiveOnLockScreen
    val paired = hostStates.size
    if (paired == 0) {
        return AidenWidgetSnapshot(
            pairedComputerCount = 0,
            onlineComputerCount = 0,
            needsYouCount = 0,
            activeRunCount = 0,
            redactSensitiveText = redact,
            updatedAtEpochMs = nowEpochMs
        )
    }
    val online = hostStates.count { it.isOnline }
    val activeRuns = hostStates.sumOf { it.activeRunCount.coerceAtLeast(0) }
    val needsYou = if (inboxState != null && inboxState.hosts.isNotEmpty()) {
        inboxState.needsYouCount.coerceAtLeast(0)
    } else {
        hostStates.sumOf { it.needsYouCount.coerceAtLeast(0) }
    }

    var topPriority = 0
    var topTimestamp = Long.MIN_VALUE
    var topTitle: String? = null
    var topDetail: String? = null
    var topInstanceId: String? = null
    var topChatId: String? = null
    fun consider(
        priority: Int,
        timestamp: Long,
        title: String,
        detail: String,
        instanceId: String,
        chatId: String?
    ) {
        if (priority > topPriority || (priority == topPriority && timestamp > topTimestamp)) {
            topPriority = priority
            topTimestamp = timestamp
            topTitle = title
            topDetail = detail
            topInstanceId = instanceId
            topChatId = chatId
        }
    }
    for (host in hostStates) {
        val machine = host.installation.name.trim().ifEmpty { host.instanceId }
        for (chat in host.chats) {
            val title = chat.title.trim().ifEmpty { machine }
            val priority = when (chat.displayRowState) {
                AidenChatRowState.WORKING -> 4
                AidenChatRowState.NEEDS_APPROVAL,
                AidenChatRowState.NEEDS_INPUT -> 3
                else -> 1
            }
            consider(
                priority = priority,
                timestamp = chat.updatedAt.toEpochMilli(),
                title = title,
                detail = machine,
                instanceId = host.instanceId,
                chatId = chat.id
            )
        }
        for (bot in host.bots) {
            val title = bot.name.trim().ifEmpty { machine }
            val needsYouBot = AidenBotAttention.needsYou(bot)
            val running = bot.sessionState == AidenBotSessionState.RUNNING && !needsYouBot
            val priority = when {
                running -> 4
                needsYouBot -> 3
                else -> 1
            }
            consider(
                priority = priority,
                timestamp = (bot.lastActiveAt ?: bot.updatedAt).toEpochMilli(),
                title = title,
                detail = machine,
                instanceId = host.instanceId,
                chatId = null
            )
        }
    }

    val sensitive = !redact
    return AidenWidgetSnapshot(
        pairedComputerCount = paired,
        onlineComputerCount = online,
        needsYouCount = needsYou,
        activeRunCount = activeRuns,
        headline = if (sensitive) topTitle else null,
        detail = if (sensitive) topDetail else null,
        topChatInstanceId = if (sensitive && topChatId != null) topInstanceId else null,
        topChatId = if (sensitive) topChatId else null,
        redactSensitiveText = redact,
        updatedAtEpochMs = nowEpochMs
    )
}

/**
 * The widget snapshot projected for change detection: identical content always compares equal,
 * regardless of when it was observed, so observers refresh only when something changed.
 */
internal fun aidenWidgetSnapshotForEquality(
    hostStates: List<AidenHostSummaryState>,
    inboxState: AidenUnifiedInboxState? = null,
    preferences: AidenNotificationPreferences = AidenNotificationPreferences()
): AidenWidgetSnapshot = buildAidenWidgetSnapshot(
    hostStates = hostStates,
    inboxState = inboxState,
    preferences = preferences,
    nowEpochMs = 0L
)

/** Pairing-membership delta between two snapshots of the paired installations. */
internal data class AidenPairingMembershipChange(
    val isInitial: Boolean,
    val addedInstanceIds: List<String>,
    val removedInstanceIds: Set<String>,
    val validInstanceIds: Set<String>
)

/**
 * Compares pairing identities only. Name, timestamp and capability updates keep the same
 * pairing identity, so they never add or remove a pairing; adding, re-pairing or unpairing
 * does.
 */
internal fun aidenPairingMembershipChange(
    previous: List<AidenPairingIdentity>?,
    current: List<AidenPairingIdentity>
): AidenPairingMembershipChange {
    val valid = current.mapTo(LinkedHashSet()) { it.instanceId }
    if (previous == null) {
        return AidenPairingMembershipChange(
            isInitial = true,
            addedInstanceIds = current.map { it.instanceId },
            removedInstanceIds = emptySet(),
            validInstanceIds = valid
        )
    }
    val previousSet = previous.toSet()
    val currentSet = current.toSet()
    val added = current.filter { it !in previousSet }.map { it.instanceId }
    val previousIds = previous.mapTo(LinkedHashSet()) { it.instanceId }
    val removed = previousIds.filterTo(LinkedHashSet()) { it !in valid }
    return AidenPairingMembershipChange(
        isInitial = false,
        addedInstanceIds = added,
        removedInstanceIds = removed,
        validInstanceIds = valid
    )
}
