package sbtbiswas.AidenOnTheGo

import sbtbiswas.AidenOnTheGo.auth.InMemoryAidenSecureStore
import sbtbiswas.AidenOnTheGo.features.remote.aidenNegotiateCapabilities
import sbtbiswas.AidenOnTheGo.features.remote.aidenNegotiableCapabilityGroupsToRequest
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.models.AidenPairingExchange
import sbtbiswas.AidenOnTheGo.models.AidenServer
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.persistence.AidenInstallationStore
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability

/** Result shape compatible with the old solo-negotiation tests, backed by the real batched path. */
internal data class AidenTestNegotiation(
    val server: AidenServer,
    val granted: List<AidenRemoteCapability>?
)

/**
 * Runs the production batched capability negotiation against a fresh in-memory
 * installation seeded with [installation], returning null when nothing changed
 * (not offered, refused, or already held).
 */
internal suspend fun aidenNegotiateForTest(
    client: AidenRemoteClient,
    offering: AidenServer,
    installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenTestNegotiation? {
    if (!stillCurrent()) return null
    val dir = kotlin.io.path.createTempDirectory("aiden-negotiate").toFile()
    try {
        val store = AidenInstallationStore(dir, InMemoryAidenSecureStore())
        val added = store.addInstallation(
            AidenPairingExchange(
                instanceId = installation.instanceId,
                deviceId = installation.deviceId,
                endpoint = installation.endpoint,
                serverSpkiSha256 = installation.serverSpkiSha256,
                credential = "test_credential_123",
                capabilities = installation.deviceCapabilities,
                displayName = installation.name
            ),
            null
        )
        val serverCaps = installation.serverCapabilities
        if (serverCaps != null && serverCaps != added.serverCapabilities) {
            store.updateServerCapabilities(
                instanceId = installation.instanceId,
                serverCapabilities = serverCaps,
                serverName = installation.name,
                deviceCapabilities = installation.deviceCapabilities,
                serverFeatures = installation.serverFeatures
            )
        }
        val result = aidenNegotiateCapabilities(
            installationStore = store,
            client = client,
            initialServer = offering,
            installationId = added.id,
            instanceId = offering.instanceId,
            isCurrent = stillCurrent
        )
        val after = store.installations.value.firstOrNull { it.id == added.id } ?: return null
        if (after.deviceCapabilities == installation.deviceCapabilities) return null
        return AidenTestNegotiation(result, after.deviceCapabilities)
    } finally {
        dir.deleteRecursively()
    }
}

internal fun aidenTestWouldRequest(
    server: AidenServer,
    installation: AidenInstallation,
    capability: AidenRemoteCapability
): Boolean = aidenNegotiableCapabilityGroupsToRequest(server, installation).flatten().contains(capability)

internal fun aidenTestBotUxCaps(
    server: AidenServer,
    installation: AidenInstallation
): List<AidenRemoteCapability> =
    aidenNegotiableCapabilityGroupsToRequest(server, installation)
        .flatten()
        .filter { it in AidenRemoteCapability.BOT_UX }
        .distinct()
