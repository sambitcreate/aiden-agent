package sbtbiswas.AidenOnTheGo

import kotlin.coroutines.CoroutineContext
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.joinAll
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Response
import okhttp3.ResponseBody.Companion.toResponseBody
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import okhttp3.mockwebserver.SocketPolicy
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import sbtbiswas.AidenOnTheGo.auth.InMemoryAidenSecureStore
import sbtbiswas.AidenOnTheGo.features.remote.AidenConnectionState
import sbtbiswas.AidenOnTheGo.features.remote.AidenHostRegistry
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.features.remote.pairing
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineFinish
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineKind
import sbtbiswas.AidenOnTheGo.models.AidenHostObjectId
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.models.AidenMachinePreferencesSnapshot
import sbtbiswas.AidenOnTheGo.models.AidenMachinePreferencesStore
import sbtbiswas.AidenOnTheGo.models.AidenPairingExchange
import sbtbiswas.AidenOnTheGo.models.AidenServerHost
import sbtbiswas.AidenOnTheGo.persistence.AidenInstallationStore
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import java.io.File
import java.io.IOException
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

class AidenHostRegistryTest {
    @get:Rule
    val tempFolder = TemporaryFolder()

    private val baseCapabilities = listOf(
        AidenRemoteCapability.SERVER_READ,
        AidenRemoteCapability.CHAT_READ,
        AidenRemoteCapability.WORKSPACE_READ,
        AidenRemoteCapability.BOT_READ
    )

    private fun jsonResponse(body: String): MockResponse =
        MockResponse()
            .setResponseCode(200)
            .setHeader("Content-Type", "application/json")
            .setBody(body)

    private fun capabilitiesJson(capabilities: List<AidenRemoteCapability>): String =
        capabilities.joinToString(",", "[", "]") { "\"${it.rawValue}\"" }

    private fun serverJson(
        instanceId: String,
        name: String,
        capabilities: List<AidenRemoteCapability> = baseCapabilities,
        features: List<String> = listOf("chat-summaries-v1"),
        host: AidenServerHost? = null
    ): String {
        val caps = capabilitiesJson(capabilities)
        val featuresJson = features.joinToString(",", "[", "]") { "\"$it\"" }
        val hostJson = host?.let {
            val platform = when (it.platform) {
                AidenServerHost.Platform.DARWIN -> "darwin"
                AidenServerHost.Platform.LINUX -> "linux"
                AidenServerHost.Platform.OTHER -> "other"
            }
            val kind = when (it.kind) {
                AidenServerHost.Kind.DESKTOP -> "desktop"
                AidenServerHost.Kind.SERVER -> "server"
            }
            ",\"host\":{\"platform\":\"$platform\",\"kind\":\"$kind\"}"
        }.orEmpty()
        return """{"protocolVersion":1,"instanceId":"$instanceId","name":"$name","appVersion":"0.74.0","capabilities":$caps,"serverCapabilities":$caps,"features":$featuresJson,"connectionMode":"lan","serverTime":"2026-12-29T12:00:00Z"$hostJson}"""
    }

    private fun workspacesJson(workspaceId: String, workspaceName: String): String =
        """{"workspaces":[{"id":"$workspaceId","name":"$workspaceName","permission":"ask","revision":"r1"}]}"""

    private fun chatSummariesJson(workspaceId: String, prefix: String): String {
        val revisionA = "rev_" + "A".repeat(43)
        val revisionB = "rev_" + "B".repeat(43)
        return """{"summaries":[
            {"id":"${prefix}_work","workspaceId":"$workspaceId","title":"Working chat","titlePending":false,"createdAt":"2026-12-29T10:00:00Z","updatedAt":"2026-12-29T12:02:00Z","revision":"$revisionA","activity":"active","rowState":"working","unread":false},
            {"id":"${prefix}_needs","workspaceId":"$workspaceId","title":"Waiting chat","titlePending":false,"createdAt":"2026-12-29T10:00:00Z","updatedAt":"2026-12-29T12:01:00Z","revision":"$revisionB","activity":"active","rowState":"needs_approval","unread":false}
        ]}""".trimIndent()
    }

    private fun botsJson(prefix: String): String =
        """{"bots":[
            {"id":"${prefix}_running","name":"Runner","purpose":"Keeps working","avatar":{"semantic":{"version":1,"shape":"orb","color":"lilac"}},"health":"ready","sessionState":"running","createdAt":"2026-12-29T10:00:00Z","updatedAt":"2026-12-29T11:00:00Z","revision":"rev_running"},
            {"id":"${prefix}_needs","name":"Helper","purpose":"Waits for you","avatar":{"semantic":{"version":1,"shape":"orb","color":"rose"}},"health":"ready","sessionState":"running","issueCount":1,"createdAt":"2026-12-29T10:00:00Z","updatedAt":"2026-12-29T11:01:00Z","revision":"rev_needs"}
        ],"maxBots":256}"""

    private fun macDispatcher(
        instanceId: String,
        name: String,
        workspaceId: String,
        workspaceName: String,
        botPrefix: String,
        capabilities: List<AidenRemoteCapability> = baseCapabilities,
        features: List<String> = listOf("chat-summaries-v1"),
        barrier: CountDownLatch? = null,
        requestLog: MutableList<String> = CopyOnWriteArrayList(),
        host: AidenServerHost? = null,
        custom: ((String, RecordedRequest) -> MockResponse?)? = null
    ): Dispatcher = object : Dispatcher() {
        override fun dispatch(request: RecordedRequest): MockResponse {
            val path = request.path ?: ""
            val route = path.substringBefore("?")
            requestLog.add("${request.method} $path")
            custom?.invoke(route, request)?.let { return it }
            if (barrier != null && (
                    route.endsWith("/server") ||
                        route.endsWith("/workspaces") ||
                        route.endsWith("/chat-summaries") ||
                        route.endsWith("/bots")
                    )
            ) {
                barrier.countDown()
                if (!barrier.await(5, TimeUnit.SECONDS)) {
                    return MockResponse().setResponseCode(503)
                }
            }
            return when {
                route.endsWith("/server") -> jsonResponse(serverJson(instanceId, name, capabilities, features, host))
                route.endsWith("/workspaces") -> jsonResponse(workspacesJson(workspaceId, workspaceName))
                route.endsWith("/chat-summaries") -> jsonResponse(chatSummariesJson(workspaceId, botPrefix))
                route.endsWith("/bots") -> jsonResponse(botsJson(botPrefix))
                else -> MockResponse().setResponseCode(404)
            }
        }
    }

    private fun addMac(
        store: AidenInstallationStore,
        server: MockWebServer,
        instanceId: String,
        deviceId: String,
        displayName: String,
        capabilities: List<AidenRemoteCapability> = baseCapabilities
    ): AidenInstallation = store.addInstallation(
        AidenPairingExchange(
            instanceId = instanceId,
            deviceId = deviceId,
            endpoint = server.url("/api/aiden/v1").toString().trimEnd('/'),
            serverSpkiSha256 = "sha256/test-$instanceId",
            credential = "secret-$instanceId",
            capabilities = capabilities,
            displayName = displayName
        ),
        trust = null
    )

    private fun testRegistry(
        store: AidenInstallationStore,
        scope: CoroutineScope = CoroutineScope(Dispatchers.Default + SupervisorJob())
    ): AidenHostRegistry = AidenHostRegistry(
        installationStore = store,
        scope = scope,
        httpClientProvider = {
            OkHttpClient.Builder()
                .retryOnConnectionFailure(false)
                .build()
        }
    )

    private fun revokedResponse(): MockResponse = MockResponse()
        .setResponseCode(401)
        .setHeader("Content-Type", "application/json")
        .setBody("""{"error":{"code":"credential_revoked","message":"Revoked","requestId":"req_revoked","retryable":false}}""")

    private suspend fun awaitUntil(timeoutMs: Long = 5_000, condition: () -> Boolean) {
        val deadline = System.currentTimeMillis() + timeoutMs
        while (!condition()) {
            if (System.currentTimeMillis() > deadline) throw AssertionError("Timed out waiting for condition")
            delay(10)
        }
    }

    private fun serverRequestCount(requests: List<String>): Int =
        requests.count { it == "GET /api/aiden/v1/server" }

    private class ManualCoroutineDispatcher : CoroutineDispatcher() {
        private val tasks = java.util.concurrent.LinkedBlockingQueue<Runnable>()

        override fun dispatch(context: CoroutineContext, block: Runnable) {
            tasks.add(block)
        }

        fun hasPending(): Boolean = tasks.isNotEmpty()

        fun runNext(timeoutMs: Long = 2_000): Boolean {
            val task = tasks.poll(timeoutMs, TimeUnit.MILLISECONDS) ?: return false
            task.run()
            return true
        }
    }

    @Test
    fun twoHostsConnectAndPopulateConcurrentlyWithoutBlockingEachOther() = runBlocking {
        val serverA = MockWebServer()
        val serverB = MockWebServer()
        val barrierA = CountDownLatch(4)
        val barrierB = CountDownLatch(4)
        val requestsA = CopyOnWriteArrayList<String>()
        val requestsB = CopyOnWriteArrayList<String>()
        serverA.dispatcher = macDispatcher(
            instanceId = "mac-a",
            name = "Studio A",
            workspaceId = "ws-a",
            workspaceName = "Workspace A",
            botPrefix = "bot-a",
            barrier = barrierA,
            requestLog = requestsA
        )
        serverB.dispatcher = macDispatcher(
            instanceId = "mac-b",
            name = "Laptop B",
            workspaceId = "ws-b",
            workspaceName = "Workspace B",
            botPrefix = "bot-b",
            barrier = barrierB,
            requestLog = requestsB
        )
        serverA.start()
        serverB.start()
        val store = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
        addMac(store, serverA, "mac-a", "device-a", "Studio A")
        addMac(store, serverB, "mac-b", "device-b", "Laptop B")
        val registry = testRegistry(store)
        try {
            withTimeout(15_000) { registry.refreshAll().join() }

            assertTrue("Host A's four reads must run concurrently", barrierA.await(0, TimeUnit.MILLISECONDS))
            assertTrue("Host B's four reads must run concurrently", barrierB.await(0, TimeUnit.MILLISECONDS))
            assertEquals(2, registry.connections.value.size)

            val connectionA = registry.connection("mac-a")!!
            val connectionB = registry.connection("mac-b")!!
            assertEquals(AidenConnectionState.CONNECTED, connectionA.connectionState.value)
            assertEquals(AidenConnectionState.CONNECTED, connectionB.connectionState.value)
            assertNull(connectionA.connectionIssue.value)
            assertNull(connectionB.connectionIssue.value)
            assertEquals("Studio A", connectionA.serverInfo.value?.name)
            assertEquals("Laptop B", connectionB.serverInfo.value?.name)

            assertEquals(listOf("ws-a"), connectionA.workspaces.value.map { it.id })
            assertEquals("Workspace A", connectionA.workspaces.value.single().name)
            assertEquals(listOf("bot-a_work", "bot-a_needs"), connectionA.chats.value.map { it.id })
            assertEquals(listOf("bot-a_running", "bot-a_needs"), connectionA.bots.value.map { it.id })

            assertEquals(listOf("ws-b"), connectionB.workspaces.value.map { it.id })
            assertEquals("Workspace B", connectionB.workspaces.value.single().name)
            assertEquals(listOf("bot-b_work", "bot-b_needs"), connectionB.chats.value.map { it.id })
            assertEquals(listOf("bot-b_running", "bot-b_needs"), connectionB.bots.value.map { it.id })

            assertNotNull(registry.client("mac-a"))
            assertNotNull(registry.client("mac-b"))

            // Each host asked all four routes; no request crossed to the other Mac.
            for (path in listOf("/api/aiden/v1/server", "/api/aiden/v1/workspaces", "/api/aiden/v1/chat-summaries", "/api/aiden/v1/bots")) {
                assertTrue("Host A missed $path: $requestsA", requestsA.any { it.endsWith(path) || it.contains("$path?") })
                assertTrue("Host B missed $path: $requestsB", requestsB.any { it.endsWith(path) || it.contains("$path?") })
            }

            val states = registry.hostStates.value
            assertEquals(2, states.size)
            assertEquals(registry.ordered.map { it.instanceId }, states.map { it.instanceId })
            val stateA = states.single { it.instanceId == "mac-a" }
            assertEquals(AidenConnectionState.CONNECTED, stateA.connectionState)
            assertEquals("Studio A", stateA.serverInfo?.name)
            assertEquals("Studio A", stateA.server?.name)
            assertEquals(1, stateA.workspaces.size)
            assertEquals(2, stateA.chats.size)
            assertEquals(2, stateA.bots.size)
            assertEquals(2, stateA.needsYouCount)
            assertEquals(2, stateA.activeRunCount)
            assertTrue(stateA.isOnline)
            val stateB = states.single { it.instanceId == "mac-b" }
            assertEquals("Workspace B", stateB.workspaces.single().name)
            assertEquals(2, stateB.needsYouCount)
            assertEquals(2, stateB.activeRunCount)
        } finally {
            registry.close()
            serverA.shutdown()
            serverB.shutdown()
        }
    }

    @Test
    fun oneHostOfflineDoesNotDisruptAnotherHost() = runBlocking {
        val serverA = MockWebServer()
        val serverB = MockWebServer()
        serverA.dispatcher = macDispatcher(
            instanceId = "mac-a",
            name = "Studio A",
            workspaceId = "ws-a",
            workspaceName = "Workspace A",
            botPrefix = "bot-a",
            custom = { _, _ ->
                MockResponse().setSocketPolicy(SocketPolicy.DISCONNECT_AT_START)
            }
        )
        serverB.dispatcher = macDispatcher(
            instanceId = "mac-b",
            name = "Laptop B",
            workspaceId = "ws-b",
            workspaceName = "Workspace B",
            botPrefix = "bot-b"
        )
        serverA.start()
        serverB.start()
        val store = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
        addMac(store, serverA, "mac-a", "device-a", "Studio A")
        addMac(store, serverB, "mac-b", "device-b", "Laptop B")
        val registry = testRegistry(store)
        try {
            withTimeout(15_000) { registry.refreshAll().join() }

            val connectionA = registry.connection("mac-a")!!
            val connectionB = registry.connection("mac-b")!!
            assertEquals(AidenConnectionState.OFFLINE, connectionA.connectionState.value)
            assertNotNull(connectionA.connectionIssue.value)
            assertFalse(connectionA.isRevoked.value)

            assertEquals(AidenConnectionState.CONNECTED, connectionB.connectionState.value)
            assertNull(connectionB.connectionIssue.value)
            assertEquals("Workspace B", connectionB.workspaces.value.single().name)
            assertEquals(2, connectionB.chats.value.size)
            assertEquals(2, connectionB.bots.value.size)
            assertNotNull(registry.client("mac-b"))

            val states = registry.hostStates.value
            assertEquals(AidenConnectionState.OFFLINE, states.single { it.instanceId == "mac-a" }.connectionState)
            assertEquals(AidenConnectionState.CONNECTED, states.single { it.instanceId == "mac-b" }.connectionState)

            // A later refresh of the healthy host still succeeds while the other stays unreachable.
            withTimeout(10_000) { registry.refresh("mac-b").join() }
            assertEquals(AidenConnectionState.CONNECTED, connectionB.connectionState.value)
            assertEquals("Workspace B", connectionB.workspaces.value.single().name)
        } finally {
            registry.close()
            serverA.shutdown()
            serverB.shutdown()
        }
    }

    @Test
    fun credentialRevokedOnOneHostDoesNotDisruptAnotherHost() = runBlocking {
        val serverA = MockWebServer()
        val serverB = MockWebServer()
        serverA.dispatcher = macDispatcher(
            instanceId = "mac-a",
            name = "Studio A",
            workspaceId = "ws-a",
            workspaceName = "Workspace A",
            botPrefix = "bot-a",
            custom = { _, _ -> revokedResponse() }
        )
        serverB.dispatcher = macDispatcher(
            instanceId = "mac-b",
            name = "Laptop B",
            workspaceId = "ws-b",
            workspaceName = "Workspace B",
            botPrefix = "bot-b"
        )
        serverA.start()
        serverB.start()
        val store = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
        addMac(store, serverA, "mac-a", "device-a", "Studio A")
        addMac(store, serverB, "mac-b", "device-b", "Laptop B")
        val registry = testRegistry(store)
        try {
            withTimeout(15_000) { registry.refreshAll().join() }

            val connectionA = registry.connection("mac-a")!!
            val connectionB = registry.connection("mac-b")!!
            assertTrue(connectionA.isRevoked.value)
            assertEquals(AidenConnectionState.NEEDS_PAIRING, connectionA.connectionState.value)
            assertNull(connectionA.client)
            assertNull(registry.client("mac-a"))
            assertNotNull(connectionA.connectionIssue.value)

            assertFalse(connectionB.isRevoked.value)
            assertEquals(AidenConnectionState.CONNECTED, connectionB.connectionState.value)
            assertNotNull(connectionB.client)
            assertEquals("Workspace B", connectionB.workspaces.value.single().name)
            assertEquals(2, connectionB.chats.value.size)
            assertEquals(2, connectionB.bots.value.size)

            val states = registry.hostStates.value
            val stateA = states.single { it.instanceId == "mac-a" }
            assertTrue(stateA.isRevoked)
            assertEquals(AidenConnectionState.NEEDS_PAIRING, stateA.connectionState)
            val stateB = states.single { it.instanceId == "mac-b" }
            assertFalse(stateB.isRevoked)
            assertTrue(stateB.isOnline)
            assertEquals(2, stateB.needsYouCount)
            assertEquals(2, stateB.activeRunCount)

            // The revoked host never reconnects; refreshing the healthy one still works.
            withTimeout(10_000) { registry.refresh("mac-a").join() }
            assertTrue(connectionA.isRevoked.value)
            assertEquals(AidenConnectionState.NEEDS_PAIRING, connectionA.connectionState.value)
            withTimeout(10_000) { registry.refresh("mac-b").join() }
            assertEquals(AidenConnectionState.CONNECTED, connectionB.connectionState.value)
        } finally {
            registry.close()
            serverA.shutdown()
            serverB.shutdown()
        }
    }

    @Test
    fun unpairingHostRemovesConnectionAndCancelsHintControllerAndJobs() = runBlocking {
        val inboxLatch = CountDownLatch(1)
        val serverA = MockWebServer()
        val serverB = MockWebServer()
        val capabilitiesWithHints = baseCapabilities + AidenRemoteCapability.INBOX_EVENTS
        serverA.dispatcher = macDispatcher(
            instanceId = "mac-a",
            name = "Studio A",
            workspaceId = "ws-a",
            workspaceName = "Workspace A",
            botPrefix = "bot-a",
            capabilities = capabilitiesWithHints,
            custom = { route, _ ->
                if (route.endsWith("/inbox/events")) {
                    inboxLatch.countDown()
                    MockResponse()
                        .setResponseCode(200)
                        .setHeader("Content-Type", "text/event-stream")
                        .setBody(": keep-alive\n".repeat(1_500))
                        .throttleBody(1, 100, TimeUnit.MILLISECONDS)
                } else {
                    null
                }
            }
        )
        serverB.dispatcher = macDispatcher(
            instanceId = "mac-b",
            name = "Laptop B",
            workspaceId = "ws-b",
            workspaceName = "Workspace B",
            botPrefix = "bot-b"
        )
        serverA.start()
        serverB.start()
        val store = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
        addMac(store, serverA, "mac-a", "device-a", "Studio A", capabilitiesWithHints)
        addMac(store, serverB, "mac-b", "device-b", "Laptop B")
        val registry = testRegistry(store)
        try {
            registry.onForegroundChanged(true)
            withTimeout(15_000) { registry.refreshAll().join() }

            val connectionA = registry.connection("mac-a")!!
            val connectionB = registry.connection("mac-b")!!
            assertTrue("mac-a should open its inbox hint stream", inboxLatch.await(5, TimeUnit.SECONDS))
            awaitUntil { connectionA.inboxHintController.activeInstanceId.value == "mac-a" }
            assertTrue(connectionA.isScopeActive)
            assertTrue(connectionB.isScopeActive)
            assertNull(connectionB.inboxHintController.activeInstanceId.value)

            val hintController = connectionA.inboxHintController
            store.removeInstallation("mac-a")
            awaitUntil { registry.connection("mac-a") == null }
            awaitUntil { connectionA.isClosed }

            assertFalse(connectionA.isScopeActive)
            assertNull(hintController.activeInstanceId.value)
            assertFalse(hintController.isForeground.value)
            assertFalse(hintController.isHintStreamConnected.value)
            assertFalse(registry.connections.value.containsKey("mac-a"))
            assertNull(registry.client("mac-a"))
            assertEquals(listOf("mac-b"), registry.hostStates.value.map { it.instanceId })

            // The other paired machine keeps its connection and data intact.
            assertEquals(connectionB, registry.connection("mac-b"))
            assertEquals(AidenConnectionState.CONNECTED, connectionB.connectionState.value)
            assertEquals("Workspace B", connectionB.workspaces.value.single().name)
            assertTrue(connectionB.isScopeActive)
        } finally {
            registry.close()
            serverA.shutdown()
            serverB.shutdown()
        }
    }

    @Test
    fun foregroundChangesPauseAndResumeAllHostHintStreams() = runBlocking {
        val counts = mapOf("mac-a" to AtomicInteger(0), "mac-b" to AtomicInteger(0))
        val capabilitiesWithHints = baseCapabilities + AidenRemoteCapability.INBOX_EVENTS
        fun hintDispatcher(
            instanceId: String,
            name: String,
            workspaceId: String,
            workspaceName: String,
            botPrefix: String,
            count: AtomicInteger
        ): Dispatcher = macDispatcher(
            instanceId = instanceId,
            name = name,
            workspaceId = workspaceId,
            workspaceName = workspaceName,
            botPrefix = botPrefix,
            capabilities = capabilitiesWithHints,
            custom = { route, _ ->
                if (route.endsWith("/inbox/events")) {
                    count.incrementAndGet()
                    MockResponse()
                        .setResponseCode(200)
                        .setHeader("Content-Type", "text/event-stream")
                        .setBody(": keep-alive\n".repeat(1_500))
                        .throttleBody(1, 100, TimeUnit.MILLISECONDS)
                } else {
                    null
                }
            }
        )
        val serverA = MockWebServer()
        val serverB = MockWebServer()
        serverA.dispatcher = hintDispatcher("mac-a", "Studio A", "ws-a", "Workspace A", "bot-a", counts.getValue("mac-a"))
        serverB.dispatcher = hintDispatcher("mac-b", "Laptop B", "ws-b", "Workspace B", "bot-b", counts.getValue("mac-b"))
        serverA.start()
        serverB.start()
        val store = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
        addMac(store, serverA, "mac-a", "device-a", "Studio A", capabilitiesWithHints)
        addMac(store, serverB, "mac-b", "device-b", "Laptop B", capabilitiesWithHints)
        val registry = testRegistry(store)
        try {
            registry.onForegroundChanged(true)
            withTimeout(15_000) { registry.refreshAll().join() }
            val connectionA = registry.connection("mac-a")!!
            val connectionB = registry.connection("mac-b")!!
            awaitUntil {
                counts.getValue("mac-a").get() >= 1 && counts.getValue("mac-b").get() >= 1 &&
                    connectionA.inboxHintController.isForeground.value &&
                    connectionB.inboxHintController.isForeground.value
            }

            registry.onForegroundChanged(false)
            assertFalse(connectionA.inboxHintController.isForeground.value)
            assertFalse(connectionB.inboxHintController.isForeground.value)
            assertFalse(connectionA.inboxHintController.isHintStreamConnected.value)
            assertFalse(connectionB.inboxHintController.isHintStreamConnected.value)
            assertEquals("mac-a", connectionA.inboxHintController.activeInstanceId.value)
            assertEquals("mac-b", connectionB.inboxHintController.activeInstanceId.value)
            delay(200)
            assertEquals(1, counts.getValue("mac-a").get())
            assertEquals(1, counts.getValue("mac-b").get())

            registry.onForegroundChanged(true)
            awaitUntil {
                counts.getValue("mac-a").get() >= 2 && counts.getValue("mac-b").get() >= 2 &&
                    connectionA.inboxHintController.isForeground.value &&
                    connectionB.inboxHintController.isForeground.value
            }
        } finally {
            registry.close()
            serverA.shutdown()
            serverB.shutdown()
        }
    }

    @Test
    fun hostObjectIdStorageKeyMatchesIosLengthPrefixedEncoding() {
        val id = AidenHostObjectId(instanceId = "mac-1", deviceId = "dev-a", objectId = "chat:1")
        assertEquals("5:mac-15:dev-a6:chat:1", id.storageKey)
        assertEquals(id, AidenHostObjectId.fromStorageKey(id.storageKey))
        assertEquals(id, AidenHostObjectId.parse(id.storageKey))

        val unicode = AidenHostObjectId(instanceId = "mø", deviceId = "dé", objectId = "😀:x")
        val expectedUnicode = buildString {
            listOf(unicode.instanceId, unicode.deviceId, unicode.objectId).forEach { segment ->
                append(segment.toByteArray(Charsets.UTF_8).size)
                append(':')
                append(segment)
            }
        }
        assertEquals(expectedUnicode, unicode.storageKey)
        assertEquals(unicode, AidenHostObjectId.fromStorageKey(unicode.storageKey))

        val emptySegments = AidenHostObjectId("", "", "")
        assertEquals("0:0:0:", emptySegments.storageKey)
        assertEquals(emptySegments, AidenHostObjectId.fromStorageKey(emptySegments.storageKey))

        val encoded = Json.encodeToString(id)
        assertEquals(id, Json.decodeFromString<AidenHostObjectId>(encoded))

        val invalidKeys = listOf(
            "",
            "1:a1:b",
            "1:a1:b1:c1:d",
            "01:a1:b1:c",
            "1:a1:b1:c0",
            "1:a1:b1:c1",
            ":a1:b1:c",
            "x:a1:b1:c",
            "1:a1:b2:c",
            "1:a1:b-1:c",
            "1:a1:b1:"
        )
        for (key in invalidKeys) {
            assertNull("Should reject storage key: $key", AidenHostObjectId.fromStorageKey(key))
        }
    }

    @Test
    fun machinePreferencesStoreRoundTripsAndUsesIosCompatibleKeys() = runBlocking {
        val dir = tempFolder.newFolder("prefs")
        val legacyFile = File(dir, "machine_preferences.json")
        legacyFile.writeText(
            """{"machines":{"legacy":{"nameOverride":"Old","symbol":"laptopcomputer","color":"slate","isHidden":true}},"defaultRunOnInstanceId":"legacy"}""",
            Charsets.UTF_8
        )
        val store = AidenMachinePreferencesStore(dir)
        try {
            store.awaitLoaded()
            val legacy = store.saved("legacy")
            assertNotNull(legacy)
            assertEquals("Old", legacy!!.nameOverride)
            assertEquals(AidenMachineKind.MACBOOK, legacy.kind)
            assertEquals(AidenMachineFinish.SPACE_BLACK, legacy.finish)
            assertTrue(legacy.isHidden)
            assertEquals("legacy", store.defaultRunOnInstanceId())

            // A machine seen for the first time takes the least-worn finish in assignment order.
            val first = store.preferences("mac-a")
            assertEquals(AidenMachineFinish.BLUE, first.finish)
            assertEquals(AidenMachineKind.IMAC, first.kind)
            val second = store.preferences("mac-b")
            assertEquals(AidenMachineFinish.ORANGE, second.finish)

            store.update("mac-a") {
                it.copy(
                    nameOverride = "  Studio Mac  ",
                    kind = AidenMachineKind.MAC_STUDIO,
                    finish = AidenMachineFinish.PURPLE,
                    isHidden = true
                )
            }
            assertEquals("Studio Mac", store.saved("mac-a")?.nameOverride)
            assertEquals("Studio Mac", store.saved("mac-a")?.nickname)
            assertEquals(AidenMachineKind.MAC_STUDIO, store.saved("mac-a")?.kind)
            assertEquals(AidenMachineFinish.PURPLE, store.saved("mac-a")?.finish)
            assertTrue(store.isHidden("mac-a"))
            store.setDefaultRunOn("mac-b")
            assertEquals("mac-b", store.defaultRunOnInstanceId())
            store.flush()
        } finally {
            store.close()
        }

        val reloaded = AidenMachinePreferencesStore(dir)
        try {
            reloaded.awaitLoaded()
            val savedA = reloaded.saved("mac-a")!!
            assertEquals("Studio Mac", savedA.nameOverride)
            assertEquals(AidenMachineKind.MAC_STUDIO, savedA.kind)
            assertEquals(AidenMachineFinish.PURPLE, savedA.finish)
            assertTrue(savedA.isHidden)
            assertEquals(AidenMachineFinish.ORANGE, reloaded.saved("mac-b")?.finish)
            assertEquals("mac-b", reloaded.defaultRunOnInstanceId())
            assertEquals("mac-b", reloaded.snapshot.value.defaultRunOn)
            assertEquals(
                AidenMachinePreferencesSnapshot(
                    machines = reloaded.snapshot.value.machines,
                    defaultRunOnInstanceId = "mac-b"
                ),
                reloaded.snapshot.value
            )
            val persisted = File(dir, "machine_preferences.json").readText(Charsets.UTF_8)
            assertTrue(persisted.contains("\"symbol\""))
            assertTrue(persisted.contains("\"color\""))
            assertTrue(persisted.contains("\"nameOverride\""))
            assertTrue(persisted.contains("\"defaultRunOnInstanceId\""))

            // A blank nickname clears, and removing the default machine clears the default too.
            reloaded.update("mac-b") { it.copy(nameOverride = "   ") }
            assertNull(reloaded.saved("mac-b")?.nameOverride)
            reloaded.remove("mac-b")
            assertNull(reloaded.saved("mac-b"))
            assertNull(reloaded.defaultRunOnInstanceId())
            reloaded.flush()
        } finally {
            reloaded.close()
        }

        val afterRemove = AidenMachinePreferencesStore(dir)
        try {
            afterRemove.awaitLoaded()
            assertEquals(setOf("legacy", "mac-a"), afterRemove.snapshot.value.machines.keys)
            assertNull(afterRemove.defaultRunOnInstanceId())
            assertNull(afterRemove.snapshot.value.defaultRunOnInstanceId)
        } finally {
            afterRemove.close()
        }
    }

    @Test
    fun machinePreferencesStoreSerializesConcurrentUpdates() = runBlocking {
        val dir = tempFolder.newFolder("concurrent-prefs")
        val store = AidenMachinePreferencesStore(dir)
        try {
            store.awaitLoaded()
            val jobs = (1..24).map { index ->
                launch(Dispatchers.Default) {
                    store.update("mac-$index") {
                        it.copy(
                            nameOverride = "Machine $index",
                            kind = if (index % 2 == 0) AidenMachineKind.MAC_MINI else AidenMachineKind.MACBOOK,
                            finish = AidenMachineFinish.assignmentOrder[(index - 1) % AidenMachineFinish.assignmentOrder.size]
                        )
                    }
                }
            }
            jobs.joinAll()
            store.flush()
            assertEquals(24, store.snapshot.value.machines.size)
            for (index in 1..24) {
                val pref = store.saved("mac-$index")
                assertNotNull(pref)
                assertEquals("Machine $index", pref?.nameOverride)
            }
        } finally {
            store.close()
        }
        val reloaded = AidenMachinePreferencesStore(dir)
        try {
            reloaded.awaitLoaded()
            assertEquals(24, reloaded.snapshot.value.machines.size)
            for (index in 1..24) {
                assertEquals("Machine $index", reloaded.saved("mac-$index")?.nameOverride)
            }
        } finally {
            reloaded.close()
        }
    }

    @Test
    fun closingHostConnectionDoesNotShutDownInjectedHttpClient() = runBlocking {
        val server = MockWebServer()
        server.dispatcher = macDispatcher(
            instanceId = "mac-a",
            name = "Studio A",
            workspaceId = "ws-a",
            workspaceName = "Workspace A",
            botPrefix = "bot-a"
        )
        server.start()
        val store = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
        addMac(store, server, "mac-a", "device-a", "Studio A")
        val sharedHttp = OkHttpClient.Builder().retryOnConnectionFailure(false).build()
        try {
            val firstRegistry = AidenHostRegistry(
                installationStore = store,
                scope = CoroutineScope(Dispatchers.Default + SupervisorJob()),
                httpClientProvider = { sharedHttp }
            )
            try {
                withTimeout(15_000) { firstRegistry.refreshAll().join() }
                val connection = firstRegistry.connection("mac-a")!!
                assertEquals(AidenConnectionState.CONNECTED, connection.connectionState.value)
                connection.close()
                assertFalse(
                    "An injected transport must stay usable after its connection closes",
                    sharedHttp.dispatcher.executorService.isShutdown
                )
            } finally {
                firstRegistry.close()
            }

            val secondRegistry = AidenHostRegistry(
                installationStore = store,
                scope = CoroutineScope(Dispatchers.Default + SupervisorJob()),
                httpClientProvider = { sharedHttp }
            )
            try {
                withTimeout(15_000) { secondRegistry.refreshAll().join() }
                assertEquals(
                    "Re-pairing with the shared transport still reaches the host",
                    AidenConnectionState.CONNECTED,
                    secondRegistry.connection("mac-a")!!.connectionState.value
                )
            } finally {
                secondRegistry.close()
            }
        } finally {
            server.shutdown()
        }
    }

    @Test
    fun switchActiveInstallationAdoptsLiveConnectionAndRejectsStaleReadAuthority() = runBlocking {
        val serverA = MockWebServer()
        val serverB = MockWebServer()
        serverA.dispatcher = macDispatcher(
            instanceId = "mac-a",
            name = "Studio A",
            workspaceId = "ws-a",
            workspaceName = "Workspace A",
            botPrefix = "bot-a"
        )
        serverB.dispatcher = macDispatcher(
            instanceId = "mac-b",
            name = "Laptop B",
            workspaceId = "ws-b",
            workspaceName = "Workspace B",
            botPrefix = "bot-b"
        )
        serverA.start()
        serverB.start()
        val store = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
        val first = addMac(store, serverA, "mac-a", "device-a", "Studio A")
        val second = addMac(store, serverB, "mac-b", "device-b", "Laptop B")
        store.setActiveInstallation(first.id)
        val coordinator = AidenRemoteCoordinator(
            installationStore = store,
            storageDir = tempFolder.newFolder("coordinator-switch"),
            scope = CoroutineScope(Dispatchers.Unconfined + SupervisorJob().apply { cancel() })
        )
        val registry = testRegistry(store)
        try {
            coordinator.refreshClient()
            val hostAClient = coordinator.client.value
            assertNotNull(hostAClient)
            assertTrue(coordinator.holdsReadAuthority(hostAClient, first.instanceId))
            assertFalse(coordinator.holdsReadAuthority(hostAClient, second.instanceId))

            withTimeout(15_000) { registry.refresh("mac-b").join() }
            val connectionB = registry.connection("mac-b")!!
            assertEquals(AidenConnectionState.CONNECTED, connectionB.connectionState.value)
            assertNotNull(connectionB.client)
            assertNotNull(connectionB.serverInfo.value)

            coordinator.switchActiveInstallation(second.id)
            assertNull("Switching without a live connection clears Host A's client", coordinator.client.value)
            assertNull(coordinator.serverInfo.value)
            assertTrue(coordinator.workspaces.value.isEmpty())
            assertEquals(AidenConnectionState.CONNECTING, coordinator.connectionState.value)
            assertFalse(coordinator.holdsReadAuthority(hostAClient, first.instanceId))

            coordinator.switchActiveInstallation(second.id, connectionB)
            assertTrue(coordinator.client.value === connectionB.client)
            assertEquals(connectionB.serverInfo.value, coordinator.serverInfo.value)
            assertEquals(connectionB.workspaces.value, coordinator.workspaces.value)
            assertEquals(AidenConnectionState.CONNECTED, coordinator.connectionState.value)
            assertTrue(coordinator.holdsReadAuthority(connectionB.client, second.instanceId))
            assertFalse(coordinator.holdsReadAuthority(hostAClient, first.instanceId))
            assertFalse(coordinator.holdsReadAuthority(connectionB.client, first.instanceId))

            coordinator.refreshClient()
            assertTrue(
                "refreshClient must keep an already adopted connected client",
                coordinator.client.value === connectionB.client
            )
            assertEquals(connectionB.serverInfo.value, coordinator.serverInfo.value)
        } finally {
            registry.close()
            serverA.shutdown()
            serverB.shutdown()
        }
    }

    @Test
    fun installationStoreGuardsStalePairingsAndConcurrentRemoveCannotResurrect() = runBlocking {
        val store = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
        val exchange = AidenPairingExchange(
            instanceId = "mac-a",
            deviceId = "device-a",
            endpoint = "https://mac-a.test/api/aiden/v1",
            serverSpkiSha256 = "sha256/test-a",
            credential = "secret-a",
            capabilities = baseCapabilities,
            displayName = "Studio A"
        )
        val first = store.addInstallation(exchange, null)
        val firstPairing = first.pairing
        Thread.sleep(5)
        val second = store.addInstallation(exchange, null)
        val secondPairing = second.pairing
        assertFalse(firstPairing == secondPairing)

        store.updateServerCapabilities(
            instanceId = first.instanceId,
            serverCapabilities = listOf(AidenRemoteCapability.CHAT_READ),
            serverName = "Stale Name",
            deviceCapabilities = listOf(AidenRemoteCapability.CHAT_READ),
            expectedPairing = firstPairing
        )
        assertEquals("Studio A", store.installations.value.single { it.id == first.id }.name)

        assertFalse(
            store.updateNegotiatedCapabilities(
                instanceId = first.instanceId,
                serverCapabilities = listOf(AidenRemoteCapability.CHAT_READ),
                serverName = "Stale Name",
                deviceCapabilities = listOf(AidenRemoteCapability.CHAT_READ),
                negotiatedCapabilities = listOf(AidenRemoteCapability.CHAT_READ),
                expectedPairing = firstPairing
            )
        )
        assertEquals("Studio A", store.installations.value.single { it.id == first.id }.name)

        store.updateServerCapabilities(
            instanceId = first.instanceId,
            serverCapabilities = listOf(AidenRemoteCapability.CHAT_READ),
            serverName = "Fresh Name",
            deviceCapabilities = listOf(AidenRemoteCapability.CHAT_READ),
            expectedPairing = secondPairing
        )
        assertEquals("Fresh Name", store.installations.value.single { it.id == first.id }.name)

        val activePairing = store.installations.value.single { it.id == first.id }.pairing
        val start = CountDownLatch(1)
        val failures = CopyOnWriteArrayList<Throwable>()
        val updaters = (1..4).map { index ->
            Thread {
                try {
                    start.await()
                    repeat(6) { iteration ->
                        store.updateServerCapabilities(
                            instanceId = first.instanceId,
                            serverCapabilities = listOf(AidenRemoteCapability.CHAT_READ),
                            serverName = "Racer-$index-$iteration",
                            deviceCapabilities = listOf(AidenRemoteCapability.CHAT_READ),
                            expectedPairing = activePairing
                        )
                    }
                } catch (error: Throwable) {
                    failures.add(error)
                }
            }.also { it.start() }
        }
        val remover = Thread {
            try {
                start.await()
                store.removeInstallation(first.id)
            } catch (error: Throwable) {
                failures.add(error)
            }
        }.also { it.start() }
        start.countDown()
        remover.join(5_000)
        updaters.forEach { it.join(5_000) }
        assertTrue(failures.isEmpty())
        assertNull(store.installations.value.firstOrNull { it.id == first.id })
        assertFalse(store.activeInstallationId.value == first.id)
    }

    @Test
    fun hostConnectionPublishesServerInfoBeforeConnected() = runBlocking {
        val workspacesRequested = CountDownLatch(1)
        val releaseWorkspaces = CountDownLatch(1)
        val server = MockWebServer()
        server.dispatcher = macDispatcher(
            instanceId = "mac-a",
            name = "Studio A",
            workspaceId = "ws-a",
            workspaceName = "Workspace A",
            botPrefix = "bot-a",
            custom = { route, _ ->
                if (route.endsWith("/workspaces")) {
                    workspacesRequested.countDown()
                    releaseWorkspaces.await(5, TimeUnit.SECONDS)
                }
                null
            }
        )
        server.start()
        val store = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
        addMac(store, server, "mac-a", "device-a", "Studio A")
        val registry = testRegistry(store)
        try {
            val refreshJob = registry.refreshAll()
            assertTrue(workspacesRequested.await(5, TimeUnit.SECONDS))
            awaitUntil {
                registry.hostStates.value.any {
                    it.instanceId == "mac-a" && it.connectionState == AidenConnectionState.CONNECTED
                }
            }
            val early = registry.hostStates.value.single { it.instanceId == "mac-a" }
            assertNotNull("serverInfo must be published before CONNECTED", early.serverInfo)
            assertEquals("Studio A", early.serverInfo?.name)
            releaseWorkspaces.countDown()
            withTimeout(15_000) { refreshJob.join() }
            assertEquals("Studio A", registry.connection("mac-a")!!.serverInfo.value?.name)
        } finally {
            releaseWorkspaces.countDown()
            registry.close()
            server.shutdown()
        }
    }

    @Test
    fun hostConnectionInitialHintReadyDoesNotRefresh() = runBlocking {
        val capabilitiesWithHints = baseCapabilities + AidenRemoteCapability.INBOX_EVENTS
        val requests = CopyOnWriteArrayList<String>()
        val body = "event: ready\ndata: {\"protocolVersion\":1,\"type\":\"ready\"}\n\n" +
            ": keep-alive\n".repeat(4_000)
        val server = MockWebServer()
        server.dispatcher = macDispatcher(
            instanceId = "mac-a",
            name = "Studio A",
            workspaceId = "ws-a",
            workspaceName = "Workspace A",
            botPrefix = "bot-a",
            capabilities = capabilitiesWithHints,
            requestLog = requests,
            custom = { route, _ ->
                if (route.endsWith("/inbox/events")) {
                    MockResponse()
                        .setResponseCode(200)
                        .setHeader("Content-Type", "text/event-stream")
                        .setBody(body)
                        .throttleBody(4096, 1_000, TimeUnit.MILLISECONDS)
                } else {
                    null
                }
            }
        )
        server.start()
        val store = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
        addMac(store, server, "mac-a", "device-a", "Studio A", capabilitiesWithHints)
        val registry = testRegistry(store)
        try {
            withTimeout(15_000) { registry.refreshAll().join() }
            registry.onForegroundChanged(true)
            val connection = registry.connection("mac-a")!!
            awaitUntil { connection.inboxHintController.isHintStreamConnected.value }
            assertEquals(1, serverRequestCount(requests))
            delay(300)
            assertEquals(
                "The initial hint ready frame must not trigger a refresh loop",
                1,
                serverRequestCount(requests)
            )
        } finally {
            registry.close()
            server.shutdown()
        }
    }

    @Test
    fun hostConnectionInboxHintInvalidationTriggersRefresh() = runBlocking {
        val capabilitiesWithHints = baseCapabilities + AidenRemoteCapability.INBOX_EVENTS
        val requests = CopyOnWriteArrayList<String>()
        val body = "event: ready\ndata: {\"protocolVersion\":1,\"type\":\"ready\"}\n\n" +
            "event: hint\ndata: {\"protocolVersion\":1,\"type\":\"hint\",\"domains\":[\"chats\"]}\n\n" +
            ": keep-alive\n".repeat(4_000)
        val server = MockWebServer()
        server.dispatcher = macDispatcher(
            instanceId = "mac-a",
            name = "Studio A",
            workspaceId = "ws-a",
            workspaceName = "Workspace A",
            botPrefix = "bot-a",
            capabilities = capabilitiesWithHints,
            requestLog = requests,
            custom = { route, _ ->
                if (route.endsWith("/inbox/events")) {
                    MockResponse()
                        .setResponseCode(200)
                        .setHeader("Content-Type", "text/event-stream")
                        .setBody(body)
                        .throttleBody(4096, 1_000, TimeUnit.MILLISECONDS)
                } else {
                    null
                }
            }
        )
        server.start()
        val store = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
        addMac(store, server, "mac-a", "device-a", "Studio A", capabilitiesWithHints)
        val registry = testRegistry(store)
        try {
            withTimeout(15_000) { registry.refreshAll().join() }
            registry.onForegroundChanged(true)
            val connection = registry.connection("mac-a")!!
            awaitUntil { connection.inboxHintController.isHintStreamConnected.value }
            awaitUntil(10_000) { serverRequestCount(requests) >= 2 }
            delay(300)
            assertEquals(2, serverRequestCount(requests))
        } finally {
            registry.close()
            server.shutdown()
        }
    }

    @Test
    fun machinePreferencesEarlyRemoveBeforeDiskLoadIsNotResurrected() = runBlocking {
        val dir = tempFolder.newFolder("prefs-early-remove")
        File(dir, "machine_preferences.json").writeText(
            """{"machines":{"mac-old":{"nameOverride":"Old","symbol":"laptopcomputer","color":"slate","isHidden":true},"mac-keep":{"nameOverride":"Keep"}},"defaultRunOnInstanceId":"mac-old"}""",
            Charsets.UTF_8
        )
        val dispatcher = ManualCoroutineDispatcher()
        val store = AidenMachinePreferencesStore(dir, dispatcher)
        try {
            store.remove("mac-old")
            assertTrue(dispatcher.runNext())
            withTimeout(2_000) { store.awaitLoaded() }
            assertNull(store.saved("mac-old"))
            assertNotNull(store.saved("mac-keep"))
            assertNull(store.defaultRunOnInstanceId())
            val persisted = File(dir, "machine_preferences.json").readText(Charsets.UTF_8)
            assertFalse(persisted.contains("mac-old"))
            assertTrue(persisted.contains("mac-keep"))
        } finally {
            store.close()
        }
    }

    @Test
    fun machinePreferencesFlushCompletesPromptlyWhenCloseRaces() = runBlocking {
        val dir = tempFolder.newFolder("prefs-close-race")
        val dispatcher = ManualCoroutineDispatcher()
        val store = AidenMachinePreferencesStore(dir, dispatcher)
        try {
            assertTrue(dispatcher.runNext())
            withTimeout(2_000) { store.awaitLoaded() }
            val flushJob = launch(Dispatchers.IO) { store.flush() }
            awaitUntil { dispatcher.hasPending() }
            store.close()
            withTimeout(2_000) { flushJob.join() }
            assertTrue(flushJob.isCompleted)
        } finally {
            store.close()
        }
    }

    @Test
    fun machinePreferencesRetainOnlyPrunesUnpairedMachines() = runBlocking {
        val dir = tempFolder.newFolder("prefs-retain")
        File(dir, "machine_preferences.json").writeText(
            """{"machines":{"mac-old":{"nameOverride":"Old"},"mac-keep":{"nameOverride":"Keep"}},"defaultRunOnInstanceId":"mac-old"}""",
            Charsets.UTF_8
        )
        val store = AidenMachinePreferencesStore(dir)
        try {
            store.awaitLoaded()
            store.retainOnly(setOf("mac-keep"))
            store.flush()
            assertNull(store.saved("mac-old"))
            assertNotNull(store.saved("mac-keep"))
            assertNull(store.defaultRunOnInstanceId())
        } finally {
            store.close()
        }
        val reloaded = AidenMachinePreferencesStore(dir)
        try {
            reloaded.awaitLoaded()
            assertEquals(setOf("mac-keep"), reloaded.snapshot.value.machines.keys)
            assertNull(reloaded.defaultRunOnInstanceId())
        } finally {
            reloaded.close()
        }
    }

    @Test
    fun hostConnectionLoadsKeepAwakeForTheSummaryAndSharedController() = runBlocking {
        val capabilities = baseCapabilities + AidenRemoteCapability.SCHEDULE_READ
        val server = MockWebServer()
        server.dispatcher = macDispatcher(
            instanceId = "mac-a",
            name = "Studio A",
            workspaceId = "ws-a",
            workspaceName = "Workspace A",
            botPrefix = "bot-a",
            capabilities = capabilities,
            host = AidenServerHost(AidenServerHost.Platform.DARWIN, AidenServerHost.Kind.DESKTOP),
            custom = { route, _ ->
                if (route.endsWith("/server/keep-awake")) {
                    jsonResponse("""{"revision":"rev_keep","supported":true,"enabled":true,"active":true}""")
                } else {
                    null
                }
            }
        )
        server.start()
        val store = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
        addMac(store, server, "mac-a", "device-a", "Studio A", capabilities)
        val registry = testRegistry(store)
        try {
            withTimeout(15_000) { registry.refreshAll().join() }
            val connection = registry.connection("mac-a")!!
            assertTrue(connection.keepAwakeEnabled)
            assertEquals(true, connection.keepAwakeState.value.isOn)
            val summary = registry.hostStates.value.single { it.instanceId == "mac-a" }
            assertTrue(summary.keepAwakeEnabled)
            assertEquals(true, summary.keepAwakeState.isOn)
        } finally {
            registry.close()
            server.shutdown()
        }
    }

    @Test
    fun switchActiveInstallationPreservesAlreadyActiveClientAndCancelsOnlyOtherPairings() = runBlocking {
        val serverA = MockWebServer()
        val serverB = MockWebServer()
        serverA.dispatcher = macDispatcher("mac-a", "Studio A", "ws-a", "Workspace A", "bot-a")
        serverB.dispatcher = macDispatcher("mac-b", "Laptop B", "ws-b", "Workspace B", "bot-b")
        serverA.start()
        serverB.start()
        val store = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
        val first = addMac(store, serverA, "mac-a", "device-a", "Studio A")
        val second = addMac(store, serverB, "mac-b", "device-b", "Laptop B")
        store.setActiveInstallation(first.id)
        val scope = CoroutineScope(Dispatchers.Default + SupervisorJob())
        val coordinator = AidenRemoteCoordinator(
            installationStore = store,
            storageDir = tempFolder.newFolder("coordinator-active-switch"),
            scope = scope,
            httpClientProvider = { OkHttpClient() }
        )
        try {
            withTimeout(15_000) {
                while (coordinator.connectionState.value != AidenConnectionState.CONNECTED ||
                    coordinator.client.value == null
                ) {
                    kotlinx.coroutines.delay(15)
                }
            }
            val initialClient = coordinator.client.value
            assertNotNull(initialClient)

            val activeWorkStarted = kotlinx.coroutines.CompletableDeferred<Unit>()
            val activeWorkCancelled = kotlinx.coroutines.CompletableDeferred<Unit>()
            coordinator.launchDetached {
                activeWorkStarted.complete(Unit)
                try {
                    kotlinx.coroutines.awaitCancellation()
                } finally {
                    activeWorkCancelled.complete(Unit)
                }
            }
            withTimeout(5_000) { activeWorkStarted.await() }

            // Re-selecting the already-active host with no adopted connection must keep both
            // its live client and its detached work instead of wedging in CONNECTING.
            coordinator.switchActiveInstallation(first.id, null)
            assertTrue(coordinator.client.value === initialClient)
            assertFalse(activeWorkCancelled.isCompleted)

            // Switching to Host B cancels Host A's detached work.
            coordinator.switchActiveInstallation(second.id, null)
            withTimeout(5_000) { activeWorkCancelled.await() }
            assertEquals(second.id, store.activeInstallationId.value)

            // Even if Host B has no client yet and is already active, switching to it triggers
            // refreshClient() so it acquires a client instead of staying wedged with client == null.
            coordinator.switchActiveInstallation(second.id, null)
            assertNotNull(coordinator.client.value)
        } finally {
            scope.coroutineContext[kotlinx.coroutines.Job]?.cancel()
            serverA.shutdown()
            serverB.shutdown()
        }
    }

    @Test
    fun connectedHostStaysConnectedSilentlyDuringRevalidation() = runBlocking {
        val serverCalls = AtomicInteger(0)
        val secondServerEntered = CountDownLatch(1)
        val releaseSecondServer = CountDownLatch(1)
        val server = MockWebServer()
        server.dispatcher = macDispatcher(
            instanceId = "mac-a",
            name = "Studio A",
            workspaceId = "ws-a",
            workspaceName = "Workspace A",
            botPrefix = "bot-a",
            custom = { route, _ ->
                if (route.endsWith("/server") && serverCalls.incrementAndGet() == 2) {
                    secondServerEntered.countDown()
                    releaseSecondServer.await(5, TimeUnit.SECONDS)
                }
                null
            }
        )
        server.start()
        val store = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
        addMac(store, server, "mac-a", "device-a", "Studio A")
        val registry = testRegistry(store)
        val observedStates = CopyOnWriteArrayList<AidenConnectionState>()
        try {
            withTimeout(15_000) { registry.refreshAll().join() }
            val connection = registry.connection("mac-a")!!
            assertEquals(AidenConnectionState.CONNECTED, connection.connectionState.value)

            val collector = launch(Dispatchers.Default) {
                connection.connectionState.collect { observedStates.add(it) }
            }
            try {
                val revalidateJob = registry.refresh("mac-a")
                assertTrue(secondServerEntered.await(5, TimeUnit.SECONDS))
                assertEquals(
                    "Already-connected host must stay CONNECTED mid-refresh",
                    AidenConnectionState.CONNECTED,
                    connection.connectionState.value
                )
                assertTrue(registry.hostStates.value.single { it.instanceId == "mac-a" }.isOnline)
                releaseSecondServer.countDown()
                withTimeout(15_000) { revalidateJob.join() }
                assertEquals(AidenConnectionState.CONNECTED, connection.connectionState.value)
                assertFalse(
                    "CONNECTED host must never transition to CONNECTING during silent refresh: $observedStates",
                    AidenConnectionState.CONNECTING in observedStates
                )
            } finally {
                collector.cancel()
            }
        } finally {
            releaseSecondServer.countDown()
            registry.close()
            server.shutdown()
        }
    }

    @Test
    fun inFlightRefreshIsNotCancelledByHintsAndCoalescesTrailingRefresh() = runBlocking {
        val workspaceCallCount = AtomicInteger(0)
        val secondWorkspaceEntered = CountDownLatch(1)
        val releaseSecondWorkspace = CountDownLatch(1)
        val requests = CopyOnWriteArrayList<String>()
        val server = MockWebServer()
        server.dispatcher = macDispatcher(
            instanceId = "mac-a",
            name = "Studio A",
            workspaceId = "ws-a",
            workspaceName = "Workspace A",
            botPrefix = "bot-a",
            requestLog = requests,
            custom = { route, _ ->
                if (route.endsWith("/workspaces")) {
                    val call = workspaceCallCount.incrementAndGet()
                    if (call == 2) {
                        secondWorkspaceEntered.countDown()
                        releaseSecondWorkspace.await(5, TimeUnit.SECONDS)
                        return@macDispatcher jsonResponse(workspacesJson("ws-a-2", "Workspace 2"))
                    }
                    if (call >= 3) {
                        return@macDispatcher jsonResponse(workspacesJson("ws-a-3", "Workspace 3"))
                    }
                }
                null
            }
        )
        server.start()
        val store = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
        addMac(store, server, "mac-a", "device-a", "Studio A")
        val registry = testRegistry(store)
        try {
            withTimeout(15_000) { registry.refreshAll().join() }
            val connection = registry.connection("mac-a")!!
            assertEquals("ws-a", connection.workspaces.value.single().id)

            val inFlight = registry.refresh("mac-a")
            assertTrue(secondWorkspaceEntered.await(5, TimeUnit.SECONDS))

            // Five rapid bursts while the refresh is running must not cancel it and must coalesce
            // into a single trailing refresh.
            val burstJobs = List(5) { registry.refresh("mac-a") }
            assertFalse("In-flight refresh must stay alive instead of cancelling", inFlight.isCancelled)
            releaseSecondWorkspace.countDown()

            withTimeout(15_000) {
                inFlight.join()
                burstJobs.joinAll()
            }
            assertEquals("ws-a-3", connection.workspaces.value.single().id)
            assertEquals(
                "Expected 1 initial + 1 in-flight + 1 coalesced trailing /server read",
                3,
                serverRequestCount(requests)
            )
        } finally {
            releaseSecondWorkspace.countDown()
            registry.close()
            server.shutdown()
        }
    }

    @Test
    fun foregroundReturnAndNetworkAvailableRecoverOfflineHosts() = runBlocking {
        val failHostA = AtomicBoolean(true)
        val serverA = MockWebServer()
        val serverB = MockWebServer()
        val requestsB = CopyOnWriteArrayList<String>()
        serverA.dispatcher = macDispatcher(
            instanceId = "mac-a",
            name = "Studio A",
            workspaceId = "ws-a",
            workspaceName = "Workspace A",
            botPrefix = "bot-a"
        )
        serverB.dispatcher = macDispatcher(
            instanceId = "mac-b",
            name = "Laptop B",
            workspaceId = "ws-b",
            workspaceName = "Workspace B",
            botPrefix = "bot-b",
            requestLog = requestsB
        )
        serverA.start()
        serverB.start()
        val store = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
        addMac(store, serverA, "mac-a", "device-a", "Studio A")
        addMac(store, serverB, "mac-b", "device-b", "Laptop B")
        val registry = AidenHostRegistry(
            installationStore = store,
            httpClientProvider = { installation ->
                OkHttpClient.Builder()
                    .retryOnConnectionFailure(false)
                    .addInterceptor { chain ->
                        if (installation.id == "mac-a" && failHostA.get()) {
                            throw IOException("host A unreachable")
                        }
                        chain.proceed(chain.request())
                    }
                    .build()
            }
        )
        try {
            withTimeout(15_000) { registry.refreshAll().join() }
            val connectionA = registry.connection("mac-a")!!
            val connectionB = registry.connection("mac-b")!!
            assertEquals(AidenConnectionState.OFFLINE, connectionA.connectionState.value)
            assertEquals(AidenConnectionState.CONNECTED, connectionB.connectionState.value)
            assertEquals(1, serverRequestCount(requestsB))

            // Returning to foreground recovers offline host A without requiring refreshAll().
            failHostA.set(false)
            withTimeout(10_000) { registry.onForegroundChanged(true).join() }
            assertEquals(AidenConnectionState.CONNECTED, connectionA.connectionState.value)
            assertEquals("ws-a", connectionA.workspaces.value.single().id)
            assertEquals("Already-connected host B should not be refreshed on foreground", 1, serverRequestCount(requestsB))

            // Drop host A offline again, then recover through onNetworkAvailable().
            failHostA.set(true)
            withTimeout(10_000) { registry.refresh("mac-a").join() }
            assertEquals(AidenConnectionState.OFFLINE, connectionA.connectionState.value)

            failHostA.set(false)
            withTimeout(10_000) { registry.onNetworkAvailable().join() }
            assertEquals(AidenConnectionState.CONNECTED, connectionA.connectionState.value)
            assertEquals("ws-a", connectionA.workspaces.value.single().id)
            assertEquals("Already-connected host B should not be refreshed on network regain", 1, serverRequestCount(requestsB))
        } finally {
            registry.close()
            serverA.shutdown()
            serverB.shutdown()
        }
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun foregroundPollLoopRecoversOfflineHostAndPollsHostWithoutInboxEvents() = runTest {
        val dispatcher = StandardTestDispatcher(testScheduler)
        val failServer = AtomicBoolean(true)
        val serverCalls = AtomicInteger(0)
        val jsonType = "application/json".toMediaType()
        val fastClient = OkHttpClient.Builder()
            .retryOnConnectionFailure(false)
            .addInterceptor { chain ->
                val request = chain.request()
                val path = request.url.encodedPath
                if (failServer.get()) throw IOException("host unreachable")
                val body = when {
                    path.endsWith("/server") -> {
                        serverCalls.incrementAndGet()
                        serverJson("mac-a", "Studio A", baseCapabilities)
                    }
                    path.endsWith("/workspaces") -> workspacesJson("ws-a", "Workspace A")
                    path.endsWith("/chat-summaries") -> chatSummariesJson("ws-a", "bot-a")
                    path.endsWith("/bots") -> botsJson("bot-a")
                    else -> """{"error":{"code":"not_found","message":"Not found","requestId":"req_404","retryable":false}}"""
                }
                Response.Builder()
                    .request(request)
                    .protocol(Protocol.HTTP_1_1)
                    .code(if (path.endsWith("/server") || path.endsWith("/workspaces") || path.endsWith("/chat-summaries") || path.endsWith("/bots")) 200 else 404)
                    .message("OK")
                    .body(body.toResponseBody(jsonType))
                    .build()
            }
            .build()

        val store = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
        store.addInstallation(
            AidenPairingExchange(
                instanceId = "mac-a",
                deviceId = "device-a",
                endpoint = "https://studio-a.aiden.test/api/aiden/v1",
                serverSpkiSha256 = "sha256/test-mac-a",
                credential = "secret-mac-a",
                capabilities = baseCapabilities,
                displayName = "Studio A"
            ),
            trust = null
        )
        val registry = AidenHostRegistry(
            installationStore = store,
            scope = backgroundScope,
            httpClientProvider = { fastClient },
            connectionDispatcher = dispatcher
        )
        suspend fun drainAsync(timeoutMs: Long = 3_000, condition: () -> Boolean) {
            val deadline = System.currentTimeMillis() + timeoutMs
            while (!condition()) {
                runCurrent()
                if (condition()) return
                if (System.currentTimeMillis() > deadline) throw AssertionError("Timed out draining virtual work")
                Thread.sleep(5)
            }
        }
        try {
            val initial = registry.refreshAll()
            drainAsync { initial.isCompleted }
            val connection = registry.connection("mac-a")!!
            assertEquals(AidenConnectionState.OFFLINE, connection.connectionState.value)

            // Foregrounding starts the poll loop (and tries an immediate recovery while still failing).
            registry.onForegroundChanged(true)
            runCurrent()
            drainAsync { connection.connectionState.value == AidenConnectionState.OFFLINE }

            // Host comes back online: the foreground poll loop retries after failure backoff without manual action.
            failServer.set(false)
            advanceTimeBy(75_000L)
            drainAsync { connection.connectionState.value == AidenConnectionState.CONNECTED }
            val countAfterRecovery = serverCalls.get()
            assertTrue("Expected recovery /server read", countAfterRecovery >= 1)

            // Without inbox:events, the foreground poll loop keeps polling at the focused 15s (+<=20% jitter) cadence.
            advanceTimeBy(19_000L)
            drainAsync { serverCalls.get() > countAfterRecovery }
            val countAfterPoll = serverCalls.get()
            assertTrue("Expected periodic poll for host without inbox:events", countAfterPoll > countAfterRecovery)

            // Backgrounding stops the poll loop completely.
            registry.onForegroundChanged(false)
            runCurrent()
            advanceTimeBy(600_000L)
            runCurrent()
            Thread.sleep(30)
            runCurrent()
            assertEquals("Backgrounded host must not poll", countAfterPoll, serverCalls.get())
        } finally {
            registry.close()
        }
    }

    @Test
    fun switchActiveInstallationTriggersWorkspaceRefreshWhenAdoptedConnectionHasNotLoadedWorkspaces() = runBlocking {
        val workspaceCallCount = AtomicInteger(0)
        val firstWorkspaceEntered = CountDownLatch(1)
        val releaseFirstWorkspace = CountDownLatch(1)
        val serverA = MockWebServer()
        val serverB = MockWebServer()
        serverA.dispatcher = macDispatcher("mac-a", "Studio A", "ws-a", "Workspace A", "bot-a")
        serverB.dispatcher = macDispatcher(
            instanceId = "mac-b",
            name = "Laptop B",
            workspaceId = "ws-b",
            workspaceName = "Workspace B",
            botPrefix = "bot-b",
            custom = { route, _ ->
                if (route.endsWith("/workspaces") && workspaceCallCount.incrementAndGet() == 1) {
                    firstWorkspaceEntered.countDown()
                    releaseFirstWorkspace.await(5, TimeUnit.SECONDS)
                }
                null
            }
        )
        serverA.start()
        serverB.start()
        val store = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
        val first = addMac(store, serverA, "mac-a", "device-a", "Studio A")
        val second = addMac(store, serverB, "mac-b", "device-b", "Laptop B")
        store.setActiveInstallation(first.id)
        val coordinatorScope = CoroutineScope(Dispatchers.Default + SupervisorJob())
        val coordinator = AidenRemoteCoordinator(
            installationStore = store,
            storageDir = tempFolder.newFolder("coordinator-adopt-empty-ws"),
            scope = coordinatorScope,
            httpClientProvider = { OkHttpClient.Builder().retryOnConnectionFailure(false).build() }
        )
        val registry = testRegistry(store)
        try {
            val hostBRefresh = registry.refresh("mac-b")
            val connectionB = registry.connection("mac-b")!!
            assertTrue(firstWorkspaceEntered.await(5, TimeUnit.SECONDS))
            awaitUntil {
                connectionB.connectionState.value == AidenConnectionState.CONNECTED &&
                    connectionB.serverInfo.value != null
            }
            assertTrue("Workspaces should still be empty before initial load finishes", connectionB.workspaces.value.isEmpty())

            // Adopting connectionB while CONNECTED with unloaded workspaces must trigger refreshWorkspaces().
            coordinator.switchActiveInstallation(second.id, connectionB)
            assertEquals(AidenConnectionState.CONNECTED, coordinator.connectionState.value)
            awaitUntil(10_000) {
                coordinator.workspaces.value.map { it.id } == listOf("ws-b") &&
                    coordinator.hasCompletedWorkspaceRefresh.value
            }

            releaseFirstWorkspace.countDown()
            withTimeout(15_000) { hostBRefresh.join() }
        } finally {
            releaseFirstWorkspace.countDown()
            coordinatorScope.coroutineContext[kotlinx.coroutines.Job]?.cancel()
            registry.close()
            serverA.shutdown()
            serverB.shutdown()
        }
    }
}
