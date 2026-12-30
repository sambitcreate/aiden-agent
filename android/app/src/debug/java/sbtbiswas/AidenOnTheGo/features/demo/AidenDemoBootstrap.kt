package sbtbiswas.AidenOnTheGo.features.demo

import android.content.Intent
import okhttp3.OkHttpClient
import sbtbiswas.AidenOnTheGo.auth.AidenSecureStore
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceAudioIO
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.models.AidenPairingExchange
import sbtbiswas.AidenOnTheGo.models.AidenPairingTrust
import sbtbiswas.AidenOnTheGo.networking.AidenLiveVoiceTransport
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.persistence.AidenInstallationStore
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import java.io.File
import java.security.MessageDigest
import java.time.Instant
import java.util.Base64
import java.util.concurrent.ConcurrentHashMap

/**
 * Starts the explicit in-app demo world. Nothing here touches the person's real
 * installations, Keychain/SecureStore, caches, or OkHttp clients: callers pass the
 * resulting [AidenDemoSession] into a demo-scoped coordinator/store, and only the
 * session's own snowglobe HTTP client carries [interceptor].
 */
object AidenDemoBootstrap {
    fun fromIntent(intent: Intent?, isDebuggable: Boolean = true): AidenDemoLaunch? {
        if (!isDebuggable || intent == null) return null
        return try {
            AidenDemoLaunch.fromIntent(intent)
        } catch (_: IllegalArgumentException) {
            null
        }
    }

    fun fromExtras(extras: Map<String, Any?>): AidenDemoLaunch? = AidenDemoLaunch.fromExtras(extras)

    fun start(intent: Intent?, now: Instant = Instant.now()): AidenDemoSession? =
        fromIntent(intent)?.let { start(it, now) }

    fun start(launch: AidenDemoLaunch, now: Instant = Instant.now()): AidenDemoSession {
        val world = AidenDemoWorld(launch.scenario, now)
        val interceptor = AidenDemoInterceptor(world)
        val httpClient = createDemoHttpClient(interceptor)
        val installations = launch.scenario.machines.map { spec -> demoInstallation(spec, launch.scenario, now) }
        val credentials = installations.associate { installation ->
            installation.instanceId to credentialFor(installation.instanceId)
        }
        return AidenDemoSession(launch, interceptor, httpClient, installations, credentials)
    }

    fun installations(launch: AidenDemoLaunch, now: Instant = Instant.now()): List<AidenInstallation> =
        launch.scenario.machines.map { spec -> demoInstallation(spec, launch.scenario, now) }

    fun createDemoHttpClient(interceptor: AidenDemoInterceptor): OkHttpClient =
        OkHttpClient.Builder()
            .addInterceptor(interceptor)
            .build()

    fun demoInstallation(
        spec: AidenDemoMachineSpec,
        scenario: AidenDemoScenario,
        now: Instant = Instant.now()
    ): AidenInstallation {
        val capabilities = AidenDemoContent.capabilities(scenario).map(::AidenRemoteCapability)
        return AidenInstallation(
            instanceId = spec.instanceId,
            deviceId = DEMO_DEVICE_ID,
            name = spec.displayName,
            endpoint = spec.endpoint,
            serverSpkiSha256 = DEMO_SPKI,
            pairingTrust = AidenPairingTrust(mode = "system"),
            credentialScope = AidenInstallation.makeCredentialScope(spec.instanceId, DEMO_DEVICE_ID),
            deviceCapabilities = capabilities,
            serverCapabilities = capabilities,
            createdAt = now,
            lastConnectedAt = now,
            serverFeatures = AidenDemoContent.features
        )
    }

    fun credentialFor(instanceId: String): String {
        val digest = MessageDigest.getInstance("SHA-256")
            .digest("aiden-demo-credential-$instanceId".toByteArray(Charsets.UTF_8))
        return Base64.getUrlEncoder().withoutPadding().encodeToString(digest)
    }

    const val DEMO_DEVICE_ID = "demo-device"
    private const val DEMO_SPKI = "sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="
}

class AidenDemoSession internal constructor(
    val launch: AidenDemoLaunch,
    val interceptor: AidenDemoInterceptor,
    val httpClient: OkHttpClient,
    val installations: List<AidenInstallation>,
    private val credentials: Map<String, String>
) {
    val scenario: AidenDemoScenario get() = launch.scenario
    val theme: AidenDemoTheme? get() = launch.theme
    val route: AidenDemoRoute get() = launch.route
    val defaultInstanceId: String? get() = installations.firstOrNull()?.instanceId
    val preferredInstanceId: String?
        get() = launch.machineId?.takeIf { id -> installations.any { it.instanceId == id } } ?: defaultInstanceId
    internal val world: AidenDemoWorld get() = interceptor.world

    fun installation(instanceId: String? = preferredInstanceId): AidenInstallation? =
        installations.firstOrNull { it.instanceId == instanceId }

    fun credentialFor(instanceId: String): String? = credentials[instanceId]

    /** A fresh scripted Live call pair for Demo Mode; no microphone or network is touched. */
    fun createLiveVoicePair(): Pair<AidenLiveVoiceTransport, AidenLiveVoiceAudioIO>? =
        AidenDemoLiveVoice.transport() to AidenDemoLiveVoice.audio()

    fun client(instanceId: String? = preferredInstanceId): AidenRemoteClient? {
        val installation = installation(instanceId) ?: return null
        val credential = credentialFor(installation.instanceId) ?: return null
        return AidenRemoteClient(
            installation = installation,
            credential = credential,
            customOkHttpClient = httpClient
        )
    }

    /**
     * A throwaway installation store under a demo-only child folder. Even when [parentDir]
     * is the app's files dir, the demo writes only beneath `aiden-demo-<scenario>/`, never
     * the person's own `installations.json` or encrypted credentials.
     */
    fun ephemeralInstallationStore(parentDir: File): AidenInstallationStore {
        val directory = File(parentDir, "aiden-demo-${scenario.wireValue}")
        if (directory.exists()) {
            val existing = File(directory, "installations.json")
            if (existing.isFile) existing.delete()
        }
        directory.mkdirs()
        val secureStore = InMemoryAidenDemoSecureStore()
        val store = AidenInstallationStore(directory, secureStore)
        for (installation in installations) {
            val exchange = AidenPairingExchange(
                protocolVersion = 1,
                instanceId = installation.instanceId,
                deviceId = installation.deviceId,
                credential = credentials.getValue(installation.instanceId),
                capabilities = installation.deviceCapabilities,
                endpoint = installation.endpoint,
                serverSpkiSha256 = installation.serverSpkiSha256,
                displayName = installation.name
            )
            store.addInstallation(exchange, installation.pairingTrust)
            store.updateServerCapabilities(
                instanceId = installation.instanceId,
                serverCapabilities = installation.serverCapabilities ?: installation.deviceCapabilities,
                serverName = installation.name,
                deviceCapabilities = installation.deviceCapabilities,
                serverFeatures = installation.serverFeatures
            )
        }
        preferredInstanceId?.let(store::setActiveInstallation)
        return store
    }

    private class InMemoryAidenDemoSecureStore : AidenSecureStore {
        private val values = ConcurrentHashMap<String, String>()

        override fun getCredential(scope: String): String? = values[scope]

        override fun setCredential(scope: String, credential: String) {
            values[scope] = credential
        }

        override fun removeCredential(scope: String) {
            values.remove(scope)
        }

        override fun clearAll() {
            values.clear()
        }
    }
}
