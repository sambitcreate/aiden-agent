package sbtbiswas.AidenOnTheGo

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.serialization.builtins.ListSerializer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertSame
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import sbtbiswas.AidenOnTheGo.auth.InMemoryAidenSecureStore
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.models.AidenPairingExchange
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteProtocol
import sbtbiswas.AidenOnTheGo.models.AidenWorkspace
import sbtbiswas.AidenOnTheGo.models.AidenWorkspacePermission
import sbtbiswas.AidenOnTheGo.persistence.AidenInstallationStore
import sbtbiswas.AidenOnTheGo.persistence.AidenReadSnapshotKeys
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability

class AidenRemoteCoordinatorClientTest {
    @Test
    fun recoveryExplainsNetworkTrustAndProtocolFailuresWithoutOfferingTrustBypass() {
        val classify = sbtbiswas.AidenOnTheGo.features.remote.AidenConnectionIssue.Companion
        val network = classify.classify(java.net.UnknownHostException("private-host-name"))
        org.junit.Assert.assertEquals("Check the network", network.title)
        org.junit.Assert.assertTrue(network.canRetry)
        val trust = classify.classify(javax.net.ssl.SSLPeerUnverifiedException("private certificate details"))
        org.junit.Assert.assertEquals("Verify this computer", trust.title)
        org.junit.Assert.assertFalse(trust.canRetry)
        org.junit.Assert.assertFalse(trust.message.contains("private certificate"))
        val protocol = classify.classify(sbtbiswas.AidenOnTheGo.protocol.AidenRemoteContractException.InvalidProtocolVersion)
        org.junit.Assert.assertEquals("Update required", protocol.title)
    }

    @get:Rule
    val tempFolder = TemporaryFolder()

    private fun exchange(instance: String, spki: String) = AidenPairingExchange(
        instanceId = instance,
        deviceId = "device-$instance",
        endpoint = "https://$instance.test/api/aiden/v1",
        serverSpkiSha256 = spki,
        credential = "secret-$instance",
        capabilities = listOf(AidenRemoteCapability.CHAT_READ)
    )

    @Test
    fun botDurableSessionGateReadsThePairingsSavedFeaturesUntilServerAnswers() {
        val installations = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
        val grants = listOf(AidenRemoteCapability.CHAT_READ)
        val coordinator = AidenRemoteCoordinator(
            installationStore = installations,
            storageDir = tempFolder.root,
            scope = CoroutineScope(Dispatchers.Unconfined + Job().apply { cancel() })
        )

        // A pairing that never heard /server has no features to go on.
        installations.addInstallation(exchange("fresh", "sha256/fresh"), null)
        coordinator.refreshClient()
        assertNull(coordinator.serverInfo.value)
        assertNull(coordinator.knownServerFeatures())
        assertFalse(coordinator.supportsBotDurableSession())

        // The last /server answer stands in while this connection is still on its way.
        installations.updateServerCapabilities(
            "fresh", grants, "Mac", grants,
            serverFeatures = listOf(AidenRemoteProtocol.BOT_DURABLE_SESSION_FEATURE)
        )
        assertNull(coordinator.serverInfo.value)
        assertTrue(coordinator.supportsBotDurableSession())
    }

    @Test
    fun reconnectingTheSameInstallationReusesItsPinnedHttpClient() {
        val installations = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
        val first = installations.addInstallation(exchange("one", "sha256/one"), null)
        val coordinator = AidenRemoteCoordinator(
            installationStore = installations,
            storageDir = tempFolder.root,
            scope = CoroutineScope(Dispatchers.Unconfined + Job().apply { cancel() })
        )

        coordinator.refreshClient()
        val initial = coordinator.client.value!!
        coordinator.refreshClient()
        val retried = coordinator.client.value!!

        assertNotSame("each activation still gets a fresh Remote client", initial, retried)
        assertSame(initial.customOkHttpClient, retried.customOkHttpClient)

        // A different trust anchor must never share a pinned connection pool.
        installations.addInstallation(exchange("two", "sha256/two"), null)
        coordinator.refreshClient()
        val other = coordinator.client.value!!
        assertNotSame(initial.customOkHttpClient, other.customOkHttpClient)

        installations.setActiveInstallation(first.id)
        coordinator.refreshClient()
        assertNotSame(other.customOkHttpClient, coordinator.client.value!!.customOkHttpClient)
    }

    @Test
    fun activationShowsTheLastWorkspaceListOfThatInstallationBeforeTheDesktopAnswers() {
        val installations = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
        val first = installations.addInstallation(exchange("one", "sha256/one"), null)
        val saved = listOf(
            AidenWorkspace(id = "w1", name = "Aiden", permission = AidenWorkspacePermission.ASK, revision = "r1")
        )
        // Written by an earlier run after a successful /workspaces read.
        AidenRemoteCoordinator(
            installationStore = installations,
            storageDir = tempFolder.root,
            scope = CoroutineScope(Dispatchers.Unconfined + Job().apply { cancel() })
        ).readSnapshotCache.store("one", AidenReadSnapshotKeys.WORKSPACES, saved, ListSerializer(AidenWorkspace.serializer()))
        val coordinator = AidenRemoteCoordinator(
            installationStore = installations,
            storageDir = tempFolder.root,
            // A cancelled scope means no request ever reaches the desktop.
            scope = CoroutineScope(Dispatchers.Unconfined + Job().apply { cancel() })
        )

        coordinator.refreshClient()
        assertEquals(saved, coordinator.workspaces.value)

        // Another pairing never shows the first Mac's Workspaces.
        installations.addInstallation(exchange("two", "sha256/two"), null)
        coordinator.refreshClient()
        assertEquals(emptyList<AidenWorkspace>(), coordinator.workspaces.value)

        installations.setActiveInstallation(first.id)
        coordinator.refreshClient()
        assertEquals(saved, coordinator.workspaces.value)
    }

    @Test
    fun aReadThatOutlivesItsPairingCannotRecreateOrCrossItsCache() {
        val installations = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
        val first = installations.addInstallation(exchange("one", "sha256/one"), null)
        val coordinator = AidenRemoteCoordinator(
            installationStore = installations,
            storageDir = tempFolder.root,
            scope = CoroutineScope(Dispatchers.Unconfined + Job().apply { cancel() })
        )
        val key = AidenReadSnapshotKeys.gitReview("w1")
        val serializer = ListSerializer(AidenWorkspace.serializer())
        val response = listOf(AidenWorkspace(id = "w1", name = "Aiden", permission = AidenWorkspacePermission.ASK, revision = "r1"))

        coordinator.refreshClient()
        val heldClient = coordinator.client.value
        assertTrue(coordinator.storeReadSnapshotIfCurrent(heldClient, "one", key, response, serializer))

        // Switching pairings: the held read for "one" must not publish or write.
        val second = installations.addInstallation(exchange("two", "sha256/two"), null)
        coordinator.refreshClient()
        assertFalse(coordinator.storeReadSnapshotIfCurrent(heldClient, "one", AidenReadSnapshotKeys.gitBranches("w1"), response, serializer))
        assertNull(coordinator.readSnapshotCache.load("one", AidenReadSnapshotKeys.gitBranches("w1"), serializer))
        assertNull("another pairing's cache stays untouched", coordinator.readSnapshotCache.load("two", key, serializer))

        // Removing the pairing purges it; a read that lands afterwards must not bring it back.
        installations.setActiveInstallation(first.id)
        coordinator.refreshClient()
        val removedClient = coordinator.client.value
        coordinator.removeInstallation(first.id)
        coordinator.refreshClient()
        assertFalse(coordinator.storeReadSnapshotIfCurrent(removedClient, "one", key, response, serializer))
        assertNull(coordinator.readSnapshotCache.load("one", key, serializer))
        assertEquals(second.id, installations.activeInstallation?.id)
    }

    @Test
    fun chunkForDeviceCapabilitiesRequestSplitsAbove960Utf8Bytes() {
        val allNegotiable = AidenRemoteCapability.NEGOTIABLE
        val defaultChunks = AidenRemoteCapability.chunkForDeviceCapabilitiesRequest(allNegotiable)
        // The vocabulary may grow past one batch; chunking keeps every body within the
        // 960-byte headroom below the server's 1,024-byte POST /device/capabilities cap.
        assertEquals(allNegotiable, defaultChunks.flatten())
        for (chunk in defaultChunks) {
            val serialized = """{"accepts":[${chunk.joinToString(",") { "\"${it.rawValue}\"" }}]}"""
            assertTrue(serialized.toByteArray(Charsets.UTF_8).size <= AidenRemoteCapability.MAX_NEGOTIATION_BATCH_BYTES)
        }

        // Adding synthetic extra capabilities forces clean splitting with every chunk <= 960 bytes.
        val oversized = allNegotiable + (1..20).map { AidenRemoteCapability("synthetic:capability-name-$it") }
        val splitChunks = AidenRemoteCapability.chunkForDeviceCapabilitiesRequest(oversized)
        assertTrue("oversized list must split into multiple batches", splitChunks.size >= 2)
        assertEquals(oversized, splitChunks.flatten())
        for (chunk in splitChunks) {
            val serialized = """{"accepts":[${chunk.joinToString(",") { "\"${it.rawValue}\"" }}]}"""
            assertTrue(serialized.toByteArray(Charsets.UTF_8).size <= AidenRemoteCapability.MAX_NEGOTIATION_BATCH_BYTES)
        }
    }

    @Test
    fun refreshClientOverlapsServerAndWorkspacesAndBatchesCapabilitiesInOnePost() = kotlinx.coroutines.runBlocking {
        val mockServer = okhttp3.mockwebserver.MockWebServer()
        val bothArrived = java.util.concurrent.CountDownLatch(2)
        val postBodies = java.util.concurrent.CopyOnWriteArrayList<String>()
        val requestPaths = java.util.concurrent.CopyOnWriteArrayList<String>()
        val baseCaps = listOf("server:read", "chat:read", "chat:write", "workspace:read", "bot:read", "bot:write", "tasks:read", "agents:read", "questions:respond", "skills:invoke")
        val allAdvertised = (baseCaps + AidenRemoteCapability.NEGOTIABLE.map { it.rawValue } +
            listOf("chat:agent-slider", "live:voice", "agents:workflow-resume-v1")).distinct()
        val granted = java.util.concurrent.CopyOnWriteArrayList(baseCaps)

        mockServer.dispatcher = object : okhttp3.mockwebserver.Dispatcher() {
            override fun dispatch(request: okhttp3.mockwebserver.RecordedRequest): okhttp3.mockwebserver.MockResponse {
                val path = request.path ?: ""
                requestPaths.add("${request.method} $path")
                return when {
                    request.method == "GET" && path.endsWith("/server") -> {
                        bothArrived.countDown()
                        bothArrived.await(2, java.util.concurrent.TimeUnit.SECONDS)
                        val capsJson = granted.joinToString(",") { "\"$it\"" }
                        val advertisedJson = allAdvertised.joinToString(",") { "\"$it\"" }
                        okhttp3.mockwebserver.MockResponse()
                            .setResponseCode(200)
                            .addHeader("Content-Type", "application/json")
                            .setBody(
                                """{"protocolVersion":1,"instanceId":"inst-batch","name":"Batch Mac","appVersion":"0.73.0","capabilities":[$capsJson],"serverCapabilities":[$advertisedJson],"connectionMode":"lan","serverTime":"2026-12-09T20:00:00Z","features":["chat-tasks-v1","chat-agents-v1","question-prompts-v1","chat-skills-v1","phone-run-control-v1","mobile-simulators-v1","bot-memory-v1","bot-activity-v1","chat-ui-panels-enabled-v1"]}"""
                            )
                    }
                    request.method == "GET" && path.endsWith("/workspaces") -> {
                        bothArrived.countDown()
                        bothArrived.await(2, java.util.concurrent.TimeUnit.SECONDS)
                        okhttp3.mockwebserver.MockResponse()
                            .setResponseCode(200)
                            .addHeader("Content-Type", "application/json")
                            .setBody("""{"workspaces":[{"id":"w1","name":"Workspace","permission":"ask","revision":"r1"}]}""")
                    }
                    request.method == "POST" && path.endsWith("/device/capabilities") -> {
                        val body = request.body.readUtf8()
                        postBodies.add(body)
                        val requested = Regex("\"([a-z0-9:_-]+)\"").findAll(body).map { it.groupValues[1] }.filter { it != "accepts" }.toList()
                        for (cap in requested) {
                            if (!granted.contains(cap)) granted.add(cap)
                        }
                        val capsJson = granted.joinToString(",") { "\"$it\"" }
                        okhttp3.mockwebserver.MockResponse()
                            .setResponseCode(200)
                            .addHeader("Content-Type", "application/json")
                            .setBody("""{"capabilities":[$capsJson]}""")
                    }
                    else -> okhttp3.mockwebserver.MockResponse().setResponseCode(404)
                }
            }
        }
        mockServer.start()
        try {
            val endpoint = mockServer.url("/api/aiden/v1").toString().trimEnd('/')
            val installations = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
            installations.addInstallation(
                AidenPairingExchange(
                    instanceId = "inst-batch",
                    deviceId = "dev-batch",
                    endpoint = endpoint,
                    serverSpkiSha256 = "sha256/batch",
                    credential = "cred-batch",
                    capabilities = baseCaps.map { AidenRemoteCapability(it) }
                ),
                null
            )
            val coordinatorJob = Job()
            val coordinator = AidenRemoteCoordinator(
                installationStore = installations,
                storageDir = tempFolder.root,
                scope = CoroutineScope(Dispatchers.Default + coordinatorJob),
                httpClientProvider = { okhttp3.OkHttpClient.Builder().build() }
            )
            val deadline = System.currentTimeMillis() + 5_000
            while ((coordinator.serverInfo.value == null || !coordinator.hasCompletedWorkspaceRefresh.value) &&
                System.currentTimeMillis() < deadline
            ) {
                kotlinx.coroutines.delay(15)
            }
            assertEquals("GET /server and GET /workspaces overlapped concurrently", 0L, bothArrived.count)
            assertTrue("Expected a batched POST /device/capabilities", postBodies.isNotEmpty())
            val postedNames = postBodies.flatMap { body ->
                Regex("\"([a-z0-9:_-]+)\"").findAll(body).map { it.groupValues[1] }.filter { it != "accepts" }.toList()
            }.toSet()
            val heldAtPairing = baseCaps.toSet()
            val expectedRequested = AidenRemoteCapability.REQUESTABLE
                .map { it.rawValue }
                .filterNot { it in heldAtPairing }
                .toSet()
            assertEquals("Android requests exactly its missing requestable vocabulary", expectedRequested, postedNames)
            for (body in postBodies) {
                assertTrue(body.toByteArray(Charsets.UTF_8).size <= AidenRemoteCapability.MAX_NEGOTIATION_BATCH_BYTES)
            }
            for (excluded in AidenRemoteCapability.ANDROID_REQUEST_EXCLUSIONS) {
                assertFalse("Android must not request $excluded", postedNames.contains(excluded.rawValue))
            }
            val saved = installations.activeInstallation!!
            for (cap in AidenRemoteCapability.REQUESTABLE) {
                assertTrue("Expected $cap to be persisted", saved.hasNegotiatedAccess(cap))
            }
            for (excluded in AidenRemoteCapability.ANDROID_REQUEST_EXCLUSIONS) {
                assertFalse("Excluded $excluded must not be persisted", saved.deviceCapabilities.contains(excluded))
            }

            // Subsequent reconnect must issue 0 POST /device/capabilities requests.
            postBodies.clear()
            coordinator.refreshClient()
            val reconnectDeadline = System.currentTimeMillis() + 5_000
            while ((coordinator.serverInfo.value == null || !coordinator.hasCompletedWorkspaceRefresh.value) &&
                System.currentTimeMillis() < reconnectDeadline
            ) {
                kotlinx.coroutines.delay(15)
            }
            assertEquals("Reconnect should send 0 POST /device/capabilities", 0, postBodies.size)
            coordinatorJob.cancel()
        } finally {
            mockServer.shutdown()
        }
    }

    @Test
    fun refreshClientFallsBackPerGroupOn400AndRunsAtMostOneFollowUpForUnlockedAgents() = kotlinx.coroutines.runBlocking {
        val mockServer = okhttp3.mockwebserver.MockWebServer()
        val postRequests = java.util.concurrent.CopyOnWriteArrayList<List<String>>()
        val baseCaps = listOf("server:read", "chat:read", "workspace:read", "bot:read")
        val granted = java.util.concurrent.CopyOnWriteArrayList(baseCaps)
        val unlockedAgents = java.util.concurrent.atomic.AtomicBoolean(false)

        mockServer.dispatcher = object : okhttp3.mockwebserver.Dispatcher() {
            override fun dispatch(request: okhttp3.mockwebserver.RecordedRequest): okhttp3.mockwebserver.MockResponse {
                val path = request.path ?: ""
                return when {
                    request.method == "GET" && path.endsWith("/server") -> {
                        val advertised = buildList {
                            addAll(baseCaps)
                            add("tasks:read")
                            add("agents:read")
                            add("bot:images")
                            add("schedule:cards")
                            if (unlockedAgents.get()) {
                                add("agents:worktrees")
                            }
                        }
                        val capsJson = granted.joinToString(",") { "\"$it\"" }
                        val advertisedJson = advertised.joinToString(",") { "\"$it\"" }
                        okhttp3.mockwebserver.MockResponse()
                            .setResponseCode(200)
                            .addHeader("Content-Type", "application/json")
                            .setBody(
                                """{"protocolVersion":1,"instanceId":"inst-fallback","name":"Fallback Mac","appVersion":"0.73.0","capabilities":[$capsJson],"serverCapabilities":[$advertisedJson],"connectionMode":"lan","serverTime":"2026-12-09T20:00:00Z","features":["chat-tasks-v1","chat-agents-v1"]}"""
                            )
                    }
                    request.method == "GET" && path.endsWith("/workspaces") -> {
                        okhttp3.mockwebserver.MockResponse()
                            .setResponseCode(200)
                            .addHeader("Content-Type", "application/json")
                            .setBody("""{"workspaces":[]}""")
                    }
                    request.method == "POST" && path.endsWith("/device/capabilities") -> {
                        val body = request.body.readUtf8()
                        val requested = Regex("\"([a-z0-9:_-]+)\"").findAll(body).map { it.groupValues[1] }.filter { it != "accepts" }.toList()
                        postRequests.add(requested)
                        // Reject any batch containing schedule:cards with HTTP 400 to force per-group fallback.
                        if (requested.contains("schedule:cards")) {
                            return okhttp3.mockwebserver.MockResponse()
                                .setResponseCode(400)
                                .addHeader("Content-Type", "application/json")
                                .setBody("""{"error":{"code":"invalid_request","message":"Unsupported capability","requestId":"req-1","retryable":false}}""")
                        }
                        if (requested.contains("agents:read")) {
                            unlockedAgents.set(true)
                        }
                        for (cap in requested) {
                            if (!granted.contains(cap)) granted.add(cap)
                        }
                        val capsJson = granted.joinToString(",") { "\"$it\"" }
                        okhttp3.mockwebserver.MockResponse()
                            .setResponseCode(200)
                            .addHeader("Content-Type", "application/json")
                            .setBody("""{"capabilities":[$capsJson]}""")
                    }
                    else -> okhttp3.mockwebserver.MockResponse().setResponseCode(404)
                }
            }
        }
        mockServer.start()
        try {
            val endpoint = mockServer.url("/api/aiden/v1").toString().trimEnd('/')
            val installations = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
            installations.addInstallation(
                AidenPairingExchange(
                    instanceId = "inst-fallback",
                    deviceId = "dev-fallback",
                    endpoint = endpoint,
                    serverSpkiSha256 = "sha256/fallback",
                    credential = "cred-fallback",
                    capabilities = baseCaps.map { AidenRemoteCapability(it) }
                ),
                null
            )
            val coordinatorJob = Job()
            val coordinator = AidenRemoteCoordinator(
                installationStore = installations,
                storageDir = tempFolder.root,
                scope = CoroutineScope(Dispatchers.Default + coordinatorJob),
                httpClientProvider = { okhttp3.OkHttpClient.Builder().build() }
            )
            val deadline = System.currentTimeMillis() + 5_000
            while ((coordinator.serverInfo.value == null || !coordinator.hasCompletedWorkspaceRefresh.value) &&
                System.currentTimeMillis() < deadline
            ) {
                kotlinx.coroutines.delay(15)
            }
            val saved = installations.activeInstallation!!
            assertTrue(saved.hasNegotiatedAccess(AidenRemoteCapability.TASKS_READ))
            assertTrue(saved.hasNegotiatedAccess(AidenRemoteCapability.AGENTS_READ))
            assertTrue(saved.hasNegotiatedAccess(AidenRemoteCapability.BOT_IMAGES))
            assertTrue("Follow-up batch should persist unlocked agents:worktrees", saved.hasNegotiatedAccess(AidenRemoteCapability.AGENTS_WORKTREES))
            assertFalse("Rejected schedule:cards must not be persisted", saved.hasNegotiatedAccess(AidenRemoteCapability.SCHEDULE_CARDS))
            coordinatorJob.cancel()
        } finally {
            mockServer.shutdown()
        }
    }

    @Test
    fun refreshClientFallsBackPerGroupOnUnexpectedServerErrorAndTimeoutForMixedCapabilities() = kotlinx.coroutines.runBlocking {
        for (mode in listOf("500", "timeout")) {
            val mockServer = okhttp3.mockwebserver.MockWebServer()
            val postRequests = java.util.concurrent.CopyOnWriteArrayList<List<String>>()
            val baseCaps = listOf("server:read", "chat:read", "workspace:read", "bot:read")
            val granted = java.util.concurrent.CopyOnWriteArrayList(baseCaps)
            val failedBatch = java.util.concurrent.atomic.AtomicBoolean(false)
            val advertised = baseCaps + listOf("tasks:read", "agents:read", "bot:images", "schedule:cards")
            mockServer.dispatcher = object : okhttp3.mockwebserver.Dispatcher() {
                override fun dispatch(request: okhttp3.mockwebserver.RecordedRequest): okhttp3.mockwebserver.MockResponse {
                    val path = request.path ?: ""
                    return when {
                        request.method == "GET" && path.endsWith("/server") -> {
                            val capsJson = granted.joinToString(",") { "\"$it\"" }
                            val advertisedJson = advertised.joinToString(",") { "\"$it\"" }
                            okhttp3.mockwebserver.MockResponse()
                                .setResponseCode(200)
                                .addHeader("Content-Type", "application/json")
                                .setBody(
                                    """{"protocolVersion":1,"instanceId":"inst-error","name":"Error Mac","appVersion":"0.73.0","capabilities":[$capsJson],"serverCapabilities":[$advertisedJson],"connectionMode":"lan","serverTime":"2026-12-09T20:00:00Z","features":["chat-tasks-v1","chat-agents-v1"]}"""
                                )
                        }
                        request.method == "GET" && path.endsWith("/workspaces") -> okhttp3.mockwebserver.MockResponse()
                            .setResponseCode(200)
                            .addHeader("Content-Type", "application/json")
                            .setBody("""{"workspaces":[]}""")
                        request.method == "POST" && path.endsWith("/device/capabilities") -> {
                            val body = request.body.readUtf8()
                            val requested = Regex("\"([a-z0-9:_-]+)\"").findAll(body).map { it.groupValues[1] }.filter { it != "accepts" }.toList()
                            postRequests.add(requested)
                            if (requested.size > 1 && failedBatch.compareAndSet(false, true)) {
                                if (mode == "500") {
                                    okhttp3.mockwebserver.MockResponse()
                                        .setResponseCode(500)
                                        .addHeader("Content-Type", "application/json")
                                        .setBody("""{"error":{"code":"internal_error","message":"Boom","requestId":"req-1","retryable":true}}""")
                                } else {
                                    okhttp3.mockwebserver.MockResponse().setSocketPolicy(okhttp3.mockwebserver.SocketPolicy.NO_RESPONSE)
                                }
                            } else {
                                for (cap in requested) if (!granted.contains(cap)) granted.add(cap)
                                val capsJson = granted.joinToString(",") { "\"$it\"" }
                                okhttp3.mockwebserver.MockResponse()
                                    .setResponseCode(200)
                                    .addHeader("Content-Type", "application/json")
                                    .setBody("""{"capabilities":[$capsJson]}""")
                            }
                        }
                        else -> okhttp3.mockwebserver.MockResponse().setResponseCode(404)
                    }
                }
            }
            mockServer.start()
            try {
                val endpoint = mockServer.url("/api/aiden/v1").toString().trimEnd('/')
                val installations = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
                installations.addInstallation(
                    AidenPairingExchange(
                        instanceId = "inst-error",
                        deviceId = "dev-error",
                        endpoint = endpoint,
                        serverSpkiSha256 = "sha256/error",
                        credential = "cred-error",
                        capabilities = baseCaps.map { AidenRemoteCapability(it) }
                    ),
                    null
                )
                val coordinatorJob = Job()
                val coordinator = AidenRemoteCoordinator(
                    installationStore = installations,
                    storageDir = tempFolder.root,
                    scope = CoroutineScope(Dispatchers.Default + coordinatorJob),
                    httpClientProvider = {
                        okhttp3.OkHttpClient.Builder()
                            .connectTimeout(1, java.util.concurrent.TimeUnit.SECONDS)
                            .readTimeout(500, java.util.concurrent.TimeUnit.MILLISECONDS)
                            .callTimeout(1, java.util.concurrent.TimeUnit.SECONDS)
                            .build()
                    }
                )
                val deadline = System.currentTimeMillis() + 8_000
                while ((coordinator.serverInfo.value == null || !coordinator.hasCompletedWorkspaceRefresh.value) &&
                    System.currentTimeMillis() < deadline
                ) {
                    kotlinx.coroutines.delay(15)
                }
                val saved = installations.activeInstallation!!
                for (cap in listOf(
                    AidenRemoteCapability.TASKS_READ,
                    AidenRemoteCapability.AGENTS_READ,
                    AidenRemoteCapability.BOT_IMAGES,
                    AidenRemoteCapability.SCHEDULE_CARDS
                )) {
                    assertTrue("$mode: expected $cap after per-group fallback, requests=$postRequests", saved.hasNegotiatedAccess(cap))
                }
                assertTrue("$mode: first request should be the failed batch", postRequests.first().size > 1)
                coordinatorJob.cancel()
            } finally {
                mockServer.shutdown()
            }
        }
    }

    @Test
    fun refreshClientRetriesFailedWorkspacePrefetchAfterNegotiation() = kotlinx.coroutines.runBlocking {
        val mockServer = okhttp3.mockwebserver.MockWebServer()
        val workspaceRequests = java.util.concurrent.atomic.AtomicInteger(0)
        mockServer.dispatcher = object : okhttp3.mockwebserver.Dispatcher() {
            override fun dispatch(request: okhttp3.mockwebserver.RecordedRequest): okhttp3.mockwebserver.MockResponse {
                val path = request.path ?: ""
                return when {
                    request.method == "GET" && path.endsWith("/server") -> okhttp3.mockwebserver.MockResponse()
                        .setResponseCode(200)
                        .addHeader("Content-Type", "application/json")
                        .setBody(
                            """{"protocolVersion":1,"instanceId":"inst-prefetch","name":"Prefetch Mac","appVersion":"0.73.0","capabilities":["server:read","chat:read","workspace:read"],"serverCapabilities":["server:read","chat:read","workspace:read"],"connectionMode":"lan","serverTime":"2026-12-09T20:00:00Z","features":[]}"""
                        )
                    request.method == "GET" && path.endsWith("/workspaces") -> {
                        if (workspaceRequests.incrementAndGet() == 1) {
                            okhttp3.mockwebserver.MockResponse().setResponseCode(500)
                                .setBody("""{"error":{"code":"internal_error","message":"Boom","requestId":"req-1","retryable":true}}""")
                        } else {
                            okhttp3.mockwebserver.MockResponse()
                                .setResponseCode(200)
                                .addHeader("Content-Type", "application/json")
                                .setBody("""{"workspaces":[{"id":"w1","name":"Retried","permission":"ask","revision":"r1"}]}""")
                        }
                    }
                    else -> okhttp3.mockwebserver.MockResponse().setResponseCode(404)
                }
            }
        }
        mockServer.start()
        try {
            val installations = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
            installations.addInstallation(
                AidenPairingExchange(
                    instanceId = "inst-prefetch",
                    deviceId = "dev-prefetch",
                    endpoint = mockServer.url("/api/aiden/v1").toString().trimEnd('/'),
                    serverSpkiSha256 = "sha256/prefetch",
                    credential = "cred-prefetch",
                    capabilities = listOf(AidenRemoteCapability.SERVER_READ, AidenRemoteCapability.CHAT_READ, AidenRemoteCapability.WORKSPACE_READ)
                ),
                null
            )
            val coordinatorJob = Job()
            val coordinator = AidenRemoteCoordinator(
                installationStore = installations,
                storageDir = tempFolder.root,
                scope = CoroutineScope(Dispatchers.Default + coordinatorJob),
                httpClientProvider = { okhttp3.OkHttpClient.Builder().build() }
            )
            val deadline = System.currentTimeMillis() + 5_000
            while ((coordinator.serverInfo.value == null || !coordinator.hasCompletedWorkspaceRefresh.value) &&
                System.currentTimeMillis() < deadline
            ) {
                kotlinx.coroutines.delay(15)
            }
            assertEquals(2, workspaceRequests.get())
            assertEquals(listOf("w1"), coordinator.workspaces.value.map { it.id })
            coordinatorJob.cancel()
        } finally {
            mockServer.shutdown()
        }
    }

    @Test
    fun refreshClientDoesNotApplyStalePrefetchedWorkspacesAfterReactivation() = kotlinx.coroutines.runBlocking {
        val mockServer = okhttp3.mockwebserver.MockWebServer()
        val firstWorkspaceArrived = java.util.concurrent.CountDownLatch(1)
        val releaseFirstWorkspace = java.util.concurrent.CountDownLatch(1)
        val workspaceCalls = java.util.concurrent.atomic.AtomicInteger(0)
        mockServer.dispatcher = object : okhttp3.mockwebserver.Dispatcher() {
            override fun dispatch(request: okhttp3.mockwebserver.RecordedRequest): okhttp3.mockwebserver.MockResponse {
                val path = request.path ?: ""
                return when {
                    request.method == "GET" && path.endsWith("/server") -> okhttp3.mockwebserver.MockResponse()
                        .setResponseCode(200)
                        .addHeader("Content-Type", "application/json")
                        .setBody(
                            """{"protocolVersion":1,"instanceId":"inst-stale","name":"Stale Mac","appVersion":"0.73.0","capabilities":["server:read","chat:read","workspace:read"],"serverCapabilities":["server:read","chat:read","workspace:read"],"connectionMode":"lan","serverTime":"2026-12-09T20:00:00Z","features":[]}"""
                        )
                    request.method == "GET" && path.endsWith("/workspaces") -> {
                        if (workspaceCalls.incrementAndGet() == 1) {
                            firstWorkspaceArrived.countDown()
                            releaseFirstWorkspace.await(5, java.util.concurrent.TimeUnit.SECONDS)
                            okhttp3.mockwebserver.MockResponse()
                                .setResponseCode(200)
                                .addHeader("Content-Type", "application/json")
                                .setBody("""{"workspaces":[{"id":"stale","name":"Stale","permission":"ask","revision":"r1"}]}""")
                        } else {
                            okhttp3.mockwebserver.MockResponse()
                                .setResponseCode(200)
                                .addHeader("Content-Type", "application/json")
                                .setBody("""{"workspaces":[{"id":"fresh","name":"Fresh","permission":"ask","revision":"r2"}]}""")
                        }
                    }
                    else -> okhttp3.mockwebserver.MockResponse().setResponseCode(404)
                }
            }
        }
        mockServer.start()
        try {
            val installations = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
            installations.addInstallation(
                AidenPairingExchange(
                    instanceId = "inst-stale",
                    deviceId = "dev-stale",
                    endpoint = mockServer.url("/api/aiden/v1").toString().trimEnd('/'),
                    serverSpkiSha256 = "sha256/stale",
                    credential = "cred-stale",
                    capabilities = listOf(AidenRemoteCapability.SERVER_READ, AidenRemoteCapability.CHAT_READ, AidenRemoteCapability.WORKSPACE_READ)
                ),
                null
            )
            val coordinatorJob = Job()
            val coordinator = AidenRemoteCoordinator(
                installationStore = installations,
                storageDir = tempFolder.root,
                scope = CoroutineScope(Dispatchers.Default + coordinatorJob),
                httpClientProvider = { okhttp3.OkHttpClient.Builder().build() }
            )
            coordinator.refreshClient()
            assertTrue(firstWorkspaceArrived.await(5, java.util.concurrent.TimeUnit.SECONDS))
            coordinator.refreshClient()
            val deadline = System.currentTimeMillis() + 5_000
            while ((coordinator.serverInfo.value == null || coordinator.workspaces.value.map { it.id } != listOf("fresh")) &&
                System.currentTimeMillis() < deadline
            ) {
                kotlinx.coroutines.delay(15)
            }
            assertEquals(listOf("fresh"), coordinator.workspaces.value.map { it.id })
            releaseFirstWorkspace.countDown()
            kotlinx.coroutines.delay(250)
            assertEquals("A stale prefetch must not overwrite the current activation", listOf("fresh"), coordinator.workspaces.value.map { it.id })
            coordinatorJob.cancel()
        } finally {
            mockServer.shutdown()
        }
    }
}
