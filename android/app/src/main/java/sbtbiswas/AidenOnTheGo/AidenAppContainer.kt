package sbtbiswas.AidenOnTheGo

import android.content.Context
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
import sbtbiswas.AidenOnTheGo.features.remote.AidenPairingIdentity
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.features.remote.pairing
import sbtbiswas.AidenOnTheGo.features.shell.AidenUnifiedInboxStore
import sbtbiswas.AidenOnTheGo.features.settings.AidenApprovalSettingsController
import sbtbiswas.AidenOnTheGo.features.settings.AidenRemoteClientApprovalSettings
import sbtbiswas.AidenOnTheGo.features.settings.AidenRemoteClientSettings
import sbtbiswas.AidenOnTheGo.features.settings.AidenSettingsStore
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPromptCopy
import sbtbiswas.AidenOnTheGo.intents.AidenIntentCatalogStore
import sbtbiswas.AidenOnTheGo.models.AidenAppNavigationV3Store
import sbtbiswas.AidenOnTheGo.models.AidenMachinePreferencesStore
import sbtbiswas.AidenOnTheGo.models.AidenRecentSearchesStore
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxHostInput
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.networking.AidenConnectivityNetworkAvailability
import sbtbiswas.AidenOnTheGo.notifications.AidenRemoteLiveNotificationManager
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
    val liveNotificationManager = AidenRemoteLiveNotificationManager(appContext)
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
    val machinePreferencesStore = AidenMachinePreferencesStore(filesDir)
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
    }

    internal fun close() {
        hostRegistry.close()
        machinePreferencesStore.close()
        unifiedInboxStore.stopReading()
        scope.cancel()
        demoSession?.httpClient?.let { client ->
            client.dispatcher.executorService.shutdown()
            client.connectionPool.evictAll()
        }
    }
}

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
