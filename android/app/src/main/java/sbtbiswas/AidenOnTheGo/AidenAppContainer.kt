package sbtbiswas.AidenOnTheGo

import android.content.Context
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.auth.AndroidAidenSecureStore
import sbtbiswas.AidenOnTheGo.config.AidenAppearanceMode
import sbtbiswas.AidenOnTheGo.config.AidenAppearanceStore
import sbtbiswas.AidenOnTheGo.config.AidenVoiceInputStore
import sbtbiswas.AidenOnTheGo.features.demo.AidenDemoSession
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.features.settings.AidenApprovalSettingsController
import sbtbiswas.AidenOnTheGo.features.settings.AidenRemoteClientApprovalSettings
import sbtbiswas.AidenOnTheGo.features.settings.AidenRemoteClientSettings
import sbtbiswas.AidenOnTheGo.features.settings.AidenSettingsStore
import sbtbiswas.AidenOnTheGo.intents.AidenIntentCatalogStore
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
        File(appContext.filesDir, "aiden-demo-root-${demoSession.scenario.wireValue}").apply { mkdirs() }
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
    }

    internal fun close() {
        scope.cancel()
        demoSession?.httpClient?.let { client ->
            client.dispatcher.executorService.shutdown()
            client.connectionPool.evictAll()
        }
    }
}
