package sbtbiswas.AidenOnTheGo

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collect
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.yield
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.decodeFromJsonElement
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import okhttp3.Call
import okhttp3.EventListener
import okhttp3.ResponseBody.Companion.toResponseBody
import okhttp3.ResponseBody
import okio.ForwardingSource
import okio.buffer
import okhttp3.OkHttpClient
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.SocketPolicy
import org.junit.After
import org.junit.Assert.*
import org.junit.Before
import org.junit.Test
import sbtbiswas.AidenOnTheGo.models.*
import sbtbiswas.AidenOnTheGo.diagnostics.*
import sbtbiswas.AidenOnTheGo.features.chat.AidenChatForkErrors
import sbtbiswas.AidenOnTheGo.features.remote.aidenProgressCapabilitiesToRequest
import sbtbiswas.AidenOnTheGo.networking.AidenHostQuery
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteRunEvent
import sbtbiswas.AidenOnTheGo.networking.AidenSSEParser
import sbtbiswas.AidenOnTheGo.protocol.AidenCurrentRunPrompt
import sbtbiswas.AidenOnTheGo.protocol.AidenInboxHintDomain
import sbtbiswas.AidenOnTheGo.protocol.AidenInboxHintEvent
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteContractException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorCode
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteEventType
import sbtbiswas.AidenOnTheGo.protocol.AidenSSEParserException
import sbtbiswas.AidenOnTheGo.protocol.AidenSeamlessSyncWire
import java.time.Instant
import java.util.Base64
import java.util.UUID
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.TimeUnit
import java.util.zip.GZIPInputStream

class AidenRemoteClientTest {
    private lateinit var server: MockWebServer
    private lateinit var client: AidenRemoteClient
    private lateinit var httpClient: OkHttpClient

    @Test
    fun qrAndSetupCodePairingIdentifyAndroidAndRejectOlderHostsWithoutIdentityFallback() = runBlocking {
        val endpoint = "https://desktop.test/api/aiden/v1"
        val expires = Instant.now().plusSeconds(120).truncatedTo(java.time.temporal.ChronoUnit.SECONDS)
        val payload = AidenPairingPayload(bootstrap = AidenPairingBootstrap(instanceId = "desktop", endpoint = endpoint,
            serverSpkiSha256 = "sha256/" + "A".repeat(43) + "=", secret = "S".repeat(42) + "A", expiresAt = expires), trust = AidenPairingTrust("system"))
        val code = "0123456789ABCDEFGHJK"
        val sessionId = "pairing_" + "P".repeat(32)
        val salt = ByteArray(32) { it.toByte() }
        val nonce = ByteArray(12) { (it + 32).toByte() }
        val mac = javax.crypto.Mac.getInstance("HmacSHA256")
        mac.init(javax.crypto.spec.SecretKeySpec(salt, "HmacSHA256"))
        val prk = mac.doFinal(code.toByteArray(Charsets.US_ASCII))
        mac.init(javax.crypto.spec.SecretKeySpec(prk, "HmacSHA256"))
        val key = mac.doFinal(("aiden-manual-pairing-v1\n$sessionId").toByteArray() + byteArrayOf(1))
        val cipher = javax.crypto.Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(javax.crypto.Cipher.ENCRYPT_MODE, javax.crypto.spec.SecretKeySpec(key, "AES"), javax.crypto.spec.GCMParameterSpec(128, nonce))
        // The desktop writes millisecond timestamps (`toISOString`), and the AAD binds that text.
        val wireExpires = java.time.format.DateTimeFormatter.ofPattern("yyyy-MM-dd'T'HH:mm:ss.SSS'Z'").withZone(java.time.ZoneOffset.UTC).format(expires)
        cipher.updateAAD("aiden-manual-pairing-v1\n$sessionId\n$wireExpires".toByteArray())
        val encrypted = cipher.doFinal(Json.encodeToString(payload).toByteArray())
        fun b64(bytes: ByteArray) = Base64.getUrlEncoder().withoutPadding().encodeToString(bytes)
        val sealed = AidenManualPairingBootstrap(sessionId = sessionId, expiresAt = expires, salt = b64(salt), nonce = b64(nonce),
            ciphertext = b64(encrypted.dropLast(16).toByteArray()), tag = b64(encrypted.takeLast(16).toByteArray()))
        val exchange = AidenPairingExchange(instanceId = "desktop", deviceId = "phone", credential = "C".repeat(42) + "A", capabilities = emptyList(), endpoint = endpoint, serverSpkiSha256 = payload.bootstrap.serverSpkiSha256)
        for (manual in listOf(false, true)) for (oldHost in listOf(false, true)) {
            val requests = mutableListOf<Pair<String, String>>()
            val transport = OkHttpClient.Builder().addInterceptor { chain ->
                val request = chain.request()
                val buffer = okio.Buffer(); request.body!!.writeTo(buffer)
                requests.add(request.url.encodedPath to buffer.readUtf8())
                val bootstrap = request.url.encodedPath.endsWith("/manual-bootstrap")
                val body = if (bootstrap) Json.encodeToString(sealed) else if (oldHost)
                    """{"error":{"code":"invalid_request","message":"Unsupported device type","requestId":"pair","retryable":false}}"""
                    else Json.encodeToString(exchange)
                okhttp3.Response.Builder().request(request).protocol(okhttp3.Protocol.HTTP_1_1).code(if (!bootstrap && oldHost) 400 else 200)
                    .message("pairing").body(body.toResponseBody()).build()
            }.build()
            try {
                if (manual) AidenRemoteClient.pair(manualCode = code, endpoint = endpoint, deviceName = "Phone", deviceType = AidenDeviceType.ANDROID_PHONE, customOkHttpClient = transport)
                else AidenRemoteClient.pair(payload, "Tablet", AidenDeviceType.ANDROID_TABLET, customOkHttpClient = transport)
                assertFalse("An older host must require an update", oldHost)
            } catch (error: sbtbiswas.AidenOnTheGo.protocol.AidenPairingBootstrapException.AndroidPairingUnsupported) {
                assertTrue(oldHost)
                assertTrue(error.message!!.contains("Update Aiden Agent"))
            }
            val sent = requests.filter { it.first.endsWith("/exchange") }
            assertEquals("Retry only the frozen four-field shape, never Apple identity", if (oldHost) 2 else 1, sent.size)
            for ((_, body) in sent) {
                val objectBody = Json.parseToJsonElement(body).jsonObject
                assertEquals("android", objectBody["deviceType"]!!.jsonPrimitive.content)
                if (oldHost && objectBody.keys == setOf("secret", "deviceName", "deviceType", "clientVersion")) {
                    // The retry keeps the Android identity and drops every additive field.
                    assertFalse(objectBody.containsKey("acceptsBotCapabilities"))
                }
            }
            assertEquals(if (manual) (if (oldHost) 3 else 2) else (if (oldHost) 2 else 1), requests.size)
        }
    }

    @Test
    fun pairingRetriesFrozenFourFieldShapeForMidEraHostRejectingProgressField() = runBlocking {
        val endpoint = "https://desktop.test/api/aiden/v1"
        val expires = Instant.now().plusSeconds(120).truncatedTo(java.time.temporal.ChronoUnit.SECONDS)
        val payload = AidenPairingPayload(
            bootstrap = AidenPairingBootstrap(instanceId = "desktop", endpoint = endpoint,
                serverSpkiSha256 = "sha256/" + "A".repeat(43) + "=", secret = "S".repeat(42) + "A", expiresAt = expires),
            trust = AidenPairingTrust("system")
        )
        val exchange = AidenPairingExchange(
            protocolVersion = 1,
            instanceId = "desktop",
            deviceId = "phone",
            credential = "C".repeat(42) + "A",
            capabilities = emptyList(),
            endpoint = endpoint,
            serverSpkiSha256 = payload.bootstrap.serverSpkiSha256
        )
        val bodies = mutableListOf<String>()
        val transport = OkHttpClient.Builder().addInterceptor { chain ->
            val request = chain.request()
            val buffer = okio.Buffer(); request.body!!.writeTo(buffer)
            val sent = buffer.readUtf8()
            bodies += sent
            val objectBody = Json.parseToJsonElement(sent).jsonObject
            val rejected = !objectBody.containsKey("acceptsProgressCapabilities") && !objectBody.containsKey("acceptsDisplayName")
            if (rejected) {
                okhttp3.Response.Builder().request(request).protocol(okhttp3.Protocol.HTTP_1_1).code(200)
                    .message("ok").body(Json.encodeToString(exchange).toResponseBody()).build()
            } else {
                okhttp3.Response.Builder().request(request).protocol(okhttp3.Protocol.HTTP_1_1).code(400)
                    .message("invalid")
                    .body("""{"error":{"code":"invalid_request","message":"Unknown field","requestId":"pair","retryable":false}}""".toResponseBody())
                    .build()
            }
        }.build()
        val result = AidenRemoteClient.pair(
            payload = payload,
            deviceName = "Phone",
            deviceType = AidenDeviceType.ANDROID_PHONE,
            acceptsProgressCapabilities = true,
            customOkHttpClient = transport
        )
        assertEquals("desktop", result.instanceId)
        assertEquals(2, bodies.size)
        assertEquals(true, Json.parseToJsonElement(bodies[0]).jsonObject["acceptsProgressCapabilities"]!!.jsonPrimitive.boolean)
        assertEquals(setOf("secret", "deviceName", "deviceType", "clientVersion"), Json.parseToJsonElement(bodies[1]).jsonObject.keys)
        assertEquals("android", Json.parseToJsonElement(bodies[1]).jsonObject["deviceType"]!!.jsonPrimitive.content)
    }

    @Before
    fun setup() {
        server = MockWebServer()
        server.start()

        val endpoint = server.url("/api/aiden/v1").toString()
        val installation = AidenInstallation(
            instanceId = "test_instance",
            deviceId = "test_device",
            name = "Test Mac",
            endpoint = endpoint,
            serverSpkiSha256 = "sha256/test",
            deviceCapabilities = listOf(AidenRemoteCapability.CHAT_READ, AidenRemoteCapability.CHAT_WRITE, AidenRemoteCapability.BOT_READ, AidenRemoteCapability.BOT_WRITE),
            serverCapabilities = listOf(AidenRemoteCapability.CHAT_READ, AidenRemoteCapability.CHAT_WRITE, AidenRemoteCapability.BOT_READ, AidenRemoteCapability.BOT_WRITE),
            createdAt = Instant.now()
        )

        httpClient = OkHttpClient.Builder().build()
        client = AidenRemoteClient(
            installation = installation,
            credential = "test_credential_123",
            customOkHttpClient = httpClient
        )
    }

    @After
    fun teardown() {
        server.shutdown()
    }

    @Test
    fun botSearchQueryReachesTheMacAsTypedAndPlainWordsStayLiteral() {
        // The Mac decodes a query value as URLSearchParams does: `+` is a space, then escapes.
        for (search in listOf("plan week", "release notes & more", "café ☕ 100% done+", "it's #1 = best", "a/b:c@d")) {
            val encoded = AidenHostQuery.value(search)
            assertEquals(search, java.net.URLDecoder.decode(encoded, Charsets.UTF_8.name()))
            assertFalse(search, encoded.contains("&") || encoded.contains("#") || encoded.contains(" "))
        }
        // Macs before revision 41 refuse any `%`; spaces and the separators ids, dates and cursors use never need one.
        for (value in listOf("plan week", "team: ops/weekly", "2026-10-27T12:00:00.000Z", "cur_abc==")) {
            assertFalse(value, AidenHostQuery.value(value).contains("%"))
        }
        assertEquals("caf%C3%A9+%26+bar", AidenHostQuery.value("café & bar"))
    }

    @Test
    fun quietProgressResumeCarriesEpochAndReportsOpenWithoutASnapshot() = runBlocking {
        server.enqueue(MockResponse().setHeader("Content-Type", "text/event-stream").setHeader("Aiden-Progress-Resumed", "true"))
        val opened = AtomicBoolean(false)
        val events = client.progressEvents("chat-1", after = 42, epoch = "epoch-original", onOpen = { opened.set(it) }).toList()
        assertTrue(events.isEmpty())
        assertTrue(opened.get())
        val request = server.takeRequest()
        assertEquals("epoch-original", request.getHeader("Aiden-Progress-Epoch"))
        assertEquals("42", request.getHeader("Last-Event-ID"))
    }

    @Test
    fun conditionalReadsReuseBytesOnlyWithinTheSameCredentialClient() = runBlocking {
        val body = """{"protocolVersion":1,"instanceId":"test_instance","name":"Home","capabilities":["server:read"],"serverCapabilities":["server:read"],"appVersion":"1","connectionMode":"lan","serverTime":"2026-10-06T00:00:00Z"}"""
        server.enqueue(MockResponse().setBody(body).setHeader("ETag", "W/\"snapshot\""))
        server.enqueue(MockResponse().setResponseCode(304))
        assertEquals("Home", client.server().name)
        assertEquals("Home", client.server().name)
        assertNull(server.takeRequest().getHeader("If-None-Match"))
        assertEquals("W/\"snapshot\"", server.takeRequest().getHeader("If-None-Match"))
        val replacement = AidenRemoteClient(server.url("/api/aiden/v1").toString(), "replacement", httpClient)
        server.enqueue(MockResponse().setResponseCode(304))
        try { replacement.server(); fail("Unsolicited 304 must not recover another credential's cached bytes") } catch (_: AidenRemoteClientException.Server) { }
        assertNull(server.takeRequest().getHeader("If-None-Match"))
    }

    @Test
    fun testServerInfoEndpoint() = runBlocking {
        val jsonResponse = """
            {
                "protocolVersion": 1,
                "instanceId": "test_instance",
                "name": "Sambit's Mac",
                "capabilities": ["server:read", "chat:read", "chat:write"],
                "serverCapabilities": ["server:read", "chat:read", "chat:write"],
                "appVersion": "1.0.0",
                "connectionMode": "lan",
                "serverTime": "2026-08-24T00:00:00.000Z"
            }
        """.trimIndent()

        server.enqueue(MockResponse().setBody(jsonResponse).setResponseCode(200))

        val serverInfo = client.server()
        val recorded = server.takeRequest()

        assertEquals("GET", recorded.method)
        assertEquals("/api/aiden/v1/server", recorded.path)
        assertEquals("Bearer test_credential_123", recorded.getHeader("Authorization"))
        assertEquals("test_instance", serverInfo.instanceId)
        assertEquals("Sambit's Mac", serverInfo.name)
        assertTrue(serverInfo.capabilities.contains(AidenRemoteCapability.CHAT_READ))
    }

    @Test
    fun testAppControlsUseScopedRoutesAndVerifyTheOriginalOperationReceipt() = runBlocking {
        val source = javaClass.classLoader!!.getResourceAsStream("contract.json")!!.bufferedReader().use { Json.parseToJsonElement(it.readText()).jsonObject.getValue("appControls").jsonObject }
        server.enqueue(MockResponse().setResponseCode(200).setBody(source.getValue("snapshot").toString()))
        server.enqueue(MockResponse().setResponseCode(200).setBody(source.getValue("receipt").toString()))
        val snapshot = client.appControls("chat_fixture_01", "panel_fixture_01")
        assertEquals(1, snapshot.rows.size)
        assertEquals("/api/aiden/v1/chats/chat_fixture_01/controls/panel_fixture_01", server.takeRequest().path)
        val operation = Json.decodeFromJsonElement<sbtbiswas.AidenOnTheGo.models.AidenAppControlOperation>(source.getValue("operation"))
        val receipt = client.applyAppControl("chat_fixture_01", "panel_fixture_01", operation)
        assertEquals("applied", receipt.status)
        val request = server.takeRequest()
        assertEquals("POST", request.method)
        val body = Json.parseToJsonElement(request.body.readUtf8()).jsonObject
        assertEquals("operation_fixture_01", body.getValue("operationId").jsonPrimitive.content)
        assertEquals("false", body.getValue("value").jsonPrimitive.content)
    }

    @Test
    fun aChatStartedUnderChatsAsksTheMacForAFolderOfItsOwn() = runBlocking {
        val chat = """{"id":"chat-1","workspaceId":"hidden-1","title":"New Chat","messages":[],"createdAt":"2026-08-19T07:00:00.000Z","updatedAt":"2026-08-19T07:00:01.000Z","revision":"revision-1"}"""
        server.enqueue(MockResponse().setResponseCode(201).setBody(chat))
        server.enqueue(MockResponse().setResponseCode(201).setBody(chat))
        client.createChat("default", noWorkspace = true)
        val asked = Json.parseToJsonElement(server.takeRequest().body.readUtf8()).jsonObject
        assertEquals("default", asked.getValue("workspaceId").jsonPrimitive.content)
        assertEquals("true", asked.getValue("noWorkspace").jsonPrimitive.content)
        // An ordinary create never asks (revision 51).
        client.createChat("workspace-1")
        assertFalse(Json.parseToJsonElement(server.takeRequest().body.readUtf8()).jsonObject.containsKey("noWorkspace"))
    }

    @Test
    fun providerCreationSendsExplicitVisionAndWriteOnlyKey() = runBlocking {
        server.enqueue(MockResponse().setResponseCode(201).setBody("""{"id":"custom:remote-fixture","label":"Private","models":["vision"]}"""))
        val key = UUID.fromString("10000000-0000-4000-8000-000000000001")
        val input = AidenProviderCreation("Private", "https://models.example.test/v1", needsKey = true,
            apiKey = "synthetic-provider-key", models = listOf(AidenProviderCreationModel("vision", vision = true)))
        assertTrue(input.isValid)
        assertFalse(input.toString().contains("synthetic-provider-key"))
        val receipt = client.createProvider(input, key)
        assertEquals(listOf("vision"), receipt.models)
        val request = server.takeRequest()
        assertEquals("POST", request.method)
        assertEquals("/api/aiden/v1/providers", request.path)
        assertEquals(key.toString(), request.getHeader("Idempotency-Key"))
        val body = Json.parseToJsonElement(request.body.readUtf8()).jsonObject
        assertEquals("true", body.getValue("confirmedForeground").jsonPrimitive.content)
        assertEquals("synthetic-provider-key", body.getValue("apiKey").jsonPrimitive.content)
        assertEquals("true", body.getValue("models").jsonArray[0].jsonObject.getValue("vision").jsonPrimitive.content)
        assertFalse(input.copy(baseUrl = "https://user:secret@example.test/v1").isValid)
        assertFalse(input.copy(models = emptyList()).isValid)
        assertFalse(input.copy(apiKey = "a".repeat(4097)).isValid)
        assertFalse(input.copy(baseUrl = "https://models.example.test/" + "a".repeat(2048)).isValid)
        assertFalse(input.copy(models = listOf(AidenProviderCreationModel("model\nnext"))).isValid)
        assertFalse(input.copy(label = "private\tname").isValid)
        assertTrue(input.copy(apiKey = "a".repeat(4096)).isValid)
        assertTrue(input.copy(needsKey = false, apiKey = null).isValid)
    }

    @Test
    fun testMemorySettingsUseRevisionCheckedForegroundMutation() = runBlocking {
        server.enqueue(MockResponse().setBody("""{"enabled":true,"revision":"rev_memory_1"}""").setResponseCode(200))
        server.enqueue(MockResponse().setBody("""{"enabled":false,"revision":"rev_memory_2"}""").setResponseCode(200))

        val current = client.memorySettings()
        assertTrue(current.enabled)
        val getRequest = server.takeRequest()
        assertEquals("GET", getRequest.method)
        assertEquals("/api/aiden/v1/memory/settings", getRequest.path)

        val saved = client.updateMemorySettings(current.revision, false)
        assertFalse(saved.enabled)
        val patchRequest = server.takeRequest()
        assertEquals("PATCH", patchRequest.method)
        assertEquals("rev_memory_1", patchRequest.getHeader("If-Match"))
        val body = Json.parseToJsonElement(patchRequest.body.readUtf8()).jsonObject
        assertEquals(setOf("enabled", "confirmedForeground"), body.keys)
        assertEquals("false", body.getValue("enabled").jsonPrimitive.content)
        assertEquals("true", body.getValue("confirmedForeground").jsonPrimitive.content)
    }

    @Test
    fun testScheduledRunBindsRevisionAndIdempotencyKey() = runBlocking {
        server.enqueue(
            MockResponse().setResponseCode(202).setBody(
                """
                {
                    "taskId": "task_1",
                    "runId": "run_1",
                    "status": "accepted",
                    "acceptedAt": "2026-08-30T12:00:00Z"
                }
                """.trimIndent()
            )
        )
        val key = UUID.fromString("11111111-1111-1111-1111-111111111111")

        val accepted = client.runScheduledTask("task_1", "rev_task_1", key)

        val request = server.takeRequest()
        assertEquals("POST", request.method)
        assertEquals("/api/aiden/v1/scheduled-tasks/task_1/run", request.path)
        assertEquals("rev_task_1", request.getHeader("If-Match"))
        assertEquals(key.toString(), request.getHeader("Idempotency-Key"))
        assertEquals("run_1", accepted.runId)
    }

    @Test
    fun testStartTurnEndpoint() = runBlocking {
        val exactText = """NFC café | NFD cafe\u0301 | 👩🏽‍💻 | /Users/example/Aiden Projects/π.kt | C:\Users\example\Aiden Projects\pi.kt | /api/aiden/v1/chats/chat_01?after=42 | https://example.test/a%2Fb?q=hello%20world#résumé | UUID 123e4567-e89b-12d3-a456-426614174000 | base64 SGVsbG8sIFdvcmxkIQ== | hex deadbeef0123456789ABCDEF | Authorization: Bearer visible-placeholder | visible prose keys Reasoning_Content Tool-Arguments tool.result S_e.c-r e t"""
        val jsonResponse = """
            {
                "turnId": "turn_123",
                "streamId": "stream_456",
                "status": "running",
                "subagents": {"version": 2, "runIds": ["run-private"]},
                "message": {
                    "id": "msg_123",
                    "role": "user",
                    "text": ${Json.encodeToString(exactText)},
                    "childRunId": "run-private",
                    "childTranscript": [{"role": "assistant", "text": "private child text"}],
                    "createdAt": "2026-08-24T00:00:00Z"
                }
            }
        """.trimIndent()

        server.enqueue(MockResponse().setBody(jsonResponse).setResponseCode(202))

        val turnStart = AidenTurnStart(text = exactText)
        val idempotencyKey = UUID.randomUUID()
        val response = client.startTurn("chat_1", turnStart, idempotencyKey)

        val recorded = server.takeRequest()
        assertEquals("POST", recorded.method)
        assertEquals("/api/aiden/v1/chats/chat_1/turns", recorded.path)
        assertEquals(idempotencyKey.toString().lowercase(), recorded.getHeader("Idempotency-Key"))
        val requestBody = Json.parseToJsonElement(recorded.body.readUtf8()).jsonObject
        assertEquals(setOf("text"), requestBody.keys)
        assertEquals(exactText, requestBody.getValue("text").jsonPrimitive.content)
        assertEquals("turn_123", response.turnId)
        assertEquals("stream_456", response.streamId)
        assertEquals(AidenChatRole.USER, response.message.role)
        assertEquals(exactText, response.message.text)
    }

    @Test
    fun testSSEStreamDiscardsUnterminatedDoneEvent() = runBlocking {
        val sseBody = """
            event: done
            id: 4
            data: {"protocolVersion":1,"streamId":"stream_test","sequence":4,"timestamp":"2026-09-19T00:00:00Z","type":"done","terminal":true,"payload":{"messageId":"msg_done"}}
        """.trimIndent() + "\n"
        server.enqueue(
            MockResponse()
                .setHeader("Content-Type", "text/event-stream")
                .setBody(sseBody)
        )

        assertTrue(client.openStream("chat_1", "stream_test", lastEventId = 3).toList().isEmpty())
        assertEquals("3", server.takeRequest().getHeader("Last-Event-ID"))
    }

    @Test
    fun testSSEStreamParsing() = runBlocking {
        val sseBody = """
            event: text_delta
            id: 1
            data: {"protocolVersion":1,"streamId":"stream_test","sequence":1,"timestamp":"2026-08-24T00:00:00Z","type":"text_delta","terminal":false,"payload":{"text":"Hello "}}

            event: text_delta
            id: 2
            data: {"protocolVersion":1,"streamId":"stream_test","sequence":2,"timestamp":"2026-08-24T00:00:01Z","type":"text_delta","terminal":false,"payload":{"text":"World!"}}

            event: subagent_update
            id: 3
            data: {"protocolVersion":1,"streamId":"stream_test","sequence":3,"timestamp":"2026-08-24T00:00:02Z","type":"subagent_update","terminal":false,"payload":{"childRunId":"run-private","childTranscript":["private child text"],"childResult":"private child result"}}

            event: done
            id: 4
            data: {"protocolVersion":1,"streamId":"stream_test","sequence":4,"timestamp":"2026-08-24T00:00:03Z","type":"done","terminal":true,"payload":{"messageId":"msg_done"}}

        """.trimIndent() + "\n\n"

        server.enqueue(
            MockResponse()
                .setHeader("Content-Type", "text/event-stream")
                .setBody(sseBody)
                .setResponseCode(200)
        )

        val events = client.openStream("chat_1", "stream_test").toList()

        assertEquals(4, events.size)
        assertEquals(AidenRemoteEventType.TEXT_DELTA, events[0].type)
        assertEquals(AidenRemoteEventType.TEXT_DELTA, events[1].type)
        assertEquals("subagent_update", events[2].type.rawValue)
        assertFalse(events[2].shouldApply)
        assertNull(events[2].payload)
        assertEquals(AidenRemoteEventType.DONE, events[3].type)
        assertTrue(events[3].type.isTerminal)
        assertEquals(
            listOf(AidenRemoteEventType.TEXT_DELTA, AidenRemoteEventType.TEXT_DELTA, AidenRemoteEventType.DONE),
            events.filter { it.shouldApply }.map { it.type }
        )
    }

    @Test
    fun testChatProgressEndpointsUseScopedPathsAndHistoricalTurnQuery() = runBlocking {
        server.enqueue(
            MockResponse().setResponseCode(200).setBody(
                """
                {
                  "version":1,
                  "chatId":"chat_progress",
                  "availability":"ready",
                  "epoch":"epoch_progress",
                  "revision":3,
                  "updatedAt":"2026-08-24T00:00:00Z",
                  "tasks":[{"id":1,"subject":"Check progress","status":"in_progress"}]
                }
                """.trimIndent()
            )
        )
        server.enqueue(
            MockResponse().setResponseCode(200).setBody(
                """
                {
                  "version":1,
                  "chatId":"chat_progress",
                  "turnId":"turn_previous",
                  "previousTurns":[],
                  "availability":"ready",
                  "epoch":"epoch_progress",
                  "revision":4,
                  "updatedAt":"2026-08-24T00:00:00Z",
                  "agents":[]
                }
                """.trimIndent()
            )
        )

        val tasks = client.chatTasks("chat_progress")
        val taskRequest = server.takeRequest()
        val roster = client.chatAgents("chat_progress", "turn_previous")
        val rosterRequest = server.takeRequest()

        assertEquals("/api/aiden/v1/chats/chat_progress/tasks", taskRequest.path)
        assertEquals("/api/aiden/v1/chats/chat_progress/agents?turnId=turn_previous", rosterRequest.path)
        assertEquals(1, tasks.tasks.size)
        assertEquals("turn_previous", roster.turnId)
    }

    @Test
    fun testAgentInterruptPostsToTheAgentRouteAndReturnsTheStoppedRoster() = runBlocking {
        val fixtureRoot = Json.parseToJsonElement(
            javaClass.classLoader!!.getResource("contract.json")!!.readText()
        ).jsonObject
        val stoppedRoster = fixtureRoot.getValue("agentInterrupt").jsonObject.getValue("response").toString()
        server.enqueue(MockResponse().setResponseCode(200).setBody(stoppedRoster))
        server.enqueue(MockResponse().setResponseCode(200).setBody(stoppedRoster))

        val roster = client.interruptAgent("chat_fixture_01", "agent_fixture_01")
        val request = server.takeRequest()
        assertEquals("POST", request.method)
        assertEquals("/api/aiden/v1/chats/chat_fixture_01/agents/agent_fixture_01/interrupt", request.path)
        assertNull(request.getHeader("Idempotency-Key"))
        assertEquals(
            AidenChatAgentState.STOPPED,
            roster.agents.single { it.agentId == "agent_fixture_01" }.state
        )

        // A roster for another chat is rejected, and a malformed agent ID never
        // reaches the network.
        try {
            client.interruptAgent("chat_other", "agent_fixture_01")
            fail("Expected a roster for another chat to be rejected")
        } catch (_: AidenRemoteClientException.InvalidResponse) {
        }
        try {
            client.interruptAgent("chat_fixture_01", "agent/../escape")
            fail("Expected a malformed agent ID to be rejected")
        } catch (_: AidenRemoteClientException.InvalidResponse) {
        }
        assertEquals(2, server.requestCount)
    }

    @Test
    fun testAgentControlActionsPostStrictPayloadsAndValidateInputs() = runBlocking {
        val fixtureRoot = Json.parseToJsonElement(
            javaClass.classLoader!!.getResource("contract.json")!!.readText()
        ).jsonObject
        val rosterJson = fixtureRoot.getValue("agentControl").jsonObject.getValue("agentRoster").toString()
        server.enqueue(MockResponse().setResponseCode(200).setBody(rosterJson))
        server.enqueue(MockResponse().setResponseCode(200).setBody(rosterJson))
        server.enqueue(MockResponse().setResponseCode(200).setBody(rosterJson))
        server.enqueue(MockResponse().setResponseCode(200).setBody(rosterJson))

        val steered = client.steerAgent("chat_fixture_01", "agent_fixture_bg_01", "Focus on tests")
        val steerReq = server.takeRequest()
        assertEquals("POST", steerReq.method)
        assertEquals("/api/aiden/v1/chats/chat_fixture_01/agents/agent_fixture_bg_01/steer", steerReq.path)
        assertEquals("""{"instruction":"Focus on tests"}""", steerReq.body.readUtf8())
        assertEquals("chat_fixture_01", steered.chatId)

        client.retryAgent("chat_fixture_01", "agent_fixture_bg_01")
        assertEquals("/api/aiden/v1/chats/chat_fixture_01/agents/agent_fixture_bg_01/retry", server.takeRequest().path)

        client.detachAgent("chat_fixture_01", "agent_fixture_bg_01")
        assertEquals("/api/aiden/v1/chats/chat_fixture_01/agents/agent_fixture_bg_01/detach", server.takeRequest().path)

        client.discardAgentWorktree("chat_fixture_01", "agent_fixture_bg_01", confirmed = true)
        val discardReq = server.takeRequest()
        assertEquals("/api/aiden/v1/chats/chat_fixture_01/agents/agent_fixture_bg_01/discard-worktree", discardReq.path)
        assertEquals("""{"confirmed":true}""", discardReq.body.readUtf8())

        try {
            client.discardAgentWorktree("chat_fixture_01", "agent_fixture_bg_01", confirmed = false)
            fail("Expected unconfirmed discard-worktree to be rejected")
        } catch (_: AidenRemoteClientException.InvalidResponse) {
        }
        try {
            client.steerAgent("chat_fixture_01", "agent_fixture_bg_01", "   ")
            fail("Expected blank steer instruction to be rejected")
        } catch (_: AidenRemoteClientException.InvalidResponse) {
        }
        assertEquals(4, server.requestCount)
    }

    @Test
    fun testAnswerAgentQuestionPostsReplyAndRejectsBlank() = runBlocking {
        val fixtureRoot = Json.parseToJsonElement(
            javaClass.classLoader!!.getResource("contract.json")!!.readText()
        ).jsonObject
        val rosterJson = fixtureRoot.getValue("agentQuestions").jsonObject.getValue("agentRoster").toString()
        server.enqueue(MockResponse().setResponseCode(200).setBody(rosterJson))

        val answered = client.answerAgentQuestion(
            "chat_fixture_01",
            "agent_fixture_bg_01",
            "question_fixture_01",
            "Use the staging migration path."
        )
        val req = server.takeRequest()
        assertEquals("POST", req.method)
        assertEquals(
            "/api/aiden/v1/chats/chat_fixture_01/agents/agent_fixture_bg_01/questions/question_fixture_01/answer",
            req.path
        )
        assertEquals("""{"reply":"Use the staging migration path."}""", req.body.readUtf8())
        assertEquals("chat_fixture_01", answered.chatId)
        assertEquals("question_fixture_01", answered.agents.single().pendingQuestion?.questionId)

        try {
            client.answerAgentQuestion("chat_fixture_01", "agent_fixture_bg_01", "question_fixture_01", "   ")
            fail("Expected blank question reply to be rejected")
        } catch (_: AidenRemoteClientException.InvalidResponse) {
        }
        assertEquals(1, server.requestCount)
    }

    @Test
    fun testProgressCapabilityUpgradePostsOnlyKnownGrantsAndRequiresCompleteResponse() = runBlocking {
        server.enqueue(
            MockResponse().setResponseCode(200).setBody(
                """
                {"capabilities":["chat:read","chat:write","bot:read","bot:write","tasks:read","agents:read","questions:respond","skills:invoke","app-controls:read","app-controls:respond"]}
                """.trimIndent()
            )
        )

        val capabilities = client.updateDeviceCapabilities(
            listOf(AidenRemoteCapability.TASKS_READ, AidenRemoteCapability.AGENTS_READ)
        )
        val request = server.takeRequest()
        val body = Json.parseToJsonElement(request.body.readUtf8()).jsonObject

        assertEquals("POST", request.method)
        assertEquals("/api/aiden/v1/device/capabilities", request.path)
        assertEquals(
            listOf("tasks:read", "agents:read"),
            body.getValue("accepts").jsonArray.map { it.jsonPrimitive.content }
        )
        assertTrue(capabilities.containsAll(AidenRemoteCapability.PROGRESS))
    }

    @Test
    fun testStandaloneProgressStreamRequiresChatStreamIdentityAndDirectPayload() = runBlocking {
        server.enqueue(
            MockResponse()
                .setResponseCode(200)
                .setHeader("Content-Type", "text/event-stream")
                .setBody(
                    """
                    event: task_update
                    id: 1
                    data: {"protocolVersion":1,"streamId":"chat_progress","sequence":1,"timestamp":"2026-08-24T00:00:00Z","type":"task_update","terminal":false,"payload":{"version":1,"chatId":"chat_progress","availability":"ready","epoch":"epoch_progress","revision":1,"updatedAt":"2026-08-24T00:00:00Z","tasks":[{"id":1,"subject":"Check progress","status":"completed"}]}}

                    """.trimIndent() + "\n\n"
                )
        )

        val events = client.progressEvents("chat_progress").toList()
        val request = server.takeRequest()

        assertEquals("/api/aiden/v1/chats/chat_progress/progress/events", request.path)
        assertEquals(1, events.size)
        assertEquals(AidenRemoteEventType.TASK_UPDATE, events.single().type)
        assertEquals(1, events.single().payload?.taskProgress?.tasks?.size)
        assertNull(events.single().payload?.agentRoster)
    }

    @Test
    fun testSSEChannelsRejectEventsFromTheOtherStream() = runBlocking {
        // The payload chatId intentionally matches the foreign streamId so the
        // event survives envelope parsing and reaches the channel check.
        val taskEvent = """
            event: task_update
            id: 1
            data: {"protocolVersion":1,"streamId":"stream_test","sequence":1,"timestamp":"2026-08-24T00:00:00Z","type":"task_update","terminal":false,"payload":{"version":1,"chatId":"stream_test","availability":"ready","epoch":"epoch_progress","revision":1,"updatedAt":"2026-08-24T00:00:00Z","tasks":[]}}

        """.trimIndent() + "\n\n"
        server.enqueue(
            MockResponse()
                .setResponseCode(200)
                .setHeader("Content-Type", "text/event-stream")
                .setBody(taskEvent)
        )

        try {
            client.openStream("chat_1", "stream_test").toList()
            fail("Expected a progress event on the parent stream to be rejected")
        } catch (error: AidenRemoteContractException.ProtocolViolation) {
            assertTrue(error.message.orEmpty().contains("parent stream"))
        }
        assertEquals("/api/aiden/v1/streams/stream_test/events", server.takeRequest().path)

        val parentEvent = """
            event: text_delta
            id: 1
            data: {"protocolVersion":1,"streamId":"chat_progress","sequence":1,"timestamp":"2026-08-24T00:00:00Z","type":"text_delta","terminal":false,"payload":{"text":"parent text"}}

        """.trimIndent() + "\n\n"
        server.enqueue(
            MockResponse()
                .setResponseCode(200)
                .setHeader("Content-Type", "text/event-stream")
                .setBody(parentEvent)
        )

        try {
            client.progressEvents("chat_progress").toList()
            fail("Expected a parent event on the chat progress stream to be rejected")
        } catch (error: AidenRemoteContractException.ProtocolViolation) {
            assertTrue(error.message.orEmpty().contains("chat progress stream"))
        }
        assertEquals("/api/aiden/v1/chats/chat_progress/progress/events", server.takeRequest().path)
    }

    @Test
    fun rateLimitedProgressStreamCarriesTheServerDelayFromBodyOrHeader() = runBlocking {
        fun rateLimited(details: String?, retryable: Boolean = true) = MockResponse().setResponseCode(429).setBody(
            """{"error":{"code":"rate_limited","message":"Too many progress connections.","requestId":"req_busy","retryable":$retryable${details?.let { ",\"details\":$it" } ?: ""}}}"""
        )
        suspend fun refusal(response: MockResponse): AidenRemoteClientException.Server {
            server.enqueue(response)
            try {
                client.progressEvents("chat_progress").toList()
                fail("Expected the full progress pool to be refused")
                throw AssertionError()
            } catch (error: AidenRemoteClientException.Server) {
                assertEquals("/api/aiden/v1/chats/chat_progress/progress/events", server.takeRequest().path)
                return error
            }
        }

        val both = refusal(rateLimited("""{"retryAfterSeconds":5}""").setHeader("Retry-After", "30"))
        assertTrue("the server's retryable flag survives parsing", both.isRetryableRateLimit)
        assertEquals("the body's delay wins over the header", 5, both.retryAfterSeconds)

        assertEquals(7, refusal(rateLimited(null).setHeader("Retry-After", " 7 ")).retryAfterSeconds)
        assertEquals("a long wait is capped at a minute", 60, refusal(rateLimited("""{"retryAfterSeconds":3600}""")).retryAfterSeconds)
        assertEquals("a zero wait still waits a second", 1, refusal(rateLimited(null).setHeader("Retry-After", "0")).retryAfterSeconds)
        assertNull("an HTTP-date is not a delay", refusal(rateLimited(null).setHeader("Retry-After", "Wed, 21 Oct 2026 07:28:00 GMT")).retryAfterSeconds)

        val final = refusal(rateLimited("""{"retryAfterSeconds":5}""", retryable = false))
        assertFalse("a 429 the server marked final stays final", final.isRetryableRateLimit)
        assertEquals(5, final.retryAfterSeconds)
    }

    @Test
    fun testStartTurnRejectsPrivateMetadataOutsideOpaqueParentText() = runBlocking {
        server.enqueue(
            MockResponse().setResponseCode(202).setBody(
                """
                    {
                      "turnId":"turn-private",
                      "streamId":"stream-private",
                      "status":"running",
                      "message":{
                        "id":"message-private",
                        "role":"user",
                        "text":"Visible parent text",
                        "createdAt":"2026-08-25T18:00:00.000Z",
                        "child":{"providerCredential":"private material"}
                      }
                    }
                """.trimIndent()
            )
        )

        try {
            client.startTurn("chat_1", AidenTurnStart(text = "Visible parent text"))
            fail("Expected private response metadata to be rejected")
        } catch (error: AidenRemoteContractException.UnsafePayloadField) {
            assertEquals("providerCredential", error.field)
        }
    }

    @Test
    fun testEveryChatProjectionEndpointRejectsNormalizedNestedPrivateAliases() = runBlocking {
        data class EndpointCase(
            val alias: String,
            val status: Int,
            val method: String,
            val path: String,
            val call: suspend () -> Unit
        )

        val cases = listOf(
            EndpointCase("Reasoning_Content", 200, "GET", "/api/aiden/v1/chats") { client.chats() },
            EndpointCase("Tool-Arguments", 200, "GET", "/api/aiden/v1/chats/chat-private") { client.chat("chat-private") },
            EndpointCase("tool.result", 201, "POST", "/api/aiden/v1/chats") { client.createChat("workspace-private") },
            EndpointCase("S_e.c-r e t", 201, "POST", "/api/aiden/v1/chats/chat-private/fork") {
                client.forkChat("chat-private", "revision-private", "message-private", AidenChatForkPosition.AFTER)
            },
            EndpointCase("Reasoning_Content", 201, "POST", "/api/aiden/v1/chats/chat-private/fork") {
                client.continueChatInNewChat("chat-private", "revision-private", "workspace-private")
            },
            EndpointCase("Tool-Arguments", 200, "POST", "/api/aiden/v1/chats/chat-private/fork-summary/retry") {
                client.retryForkSummary("chat-private")
            },
            EndpointCase("tool.result", 200, "POST", "/api/aiden/v1/chats/chat-private/fork-summary/skip") {
                client.skipForkSummary("chat-private")
            },
            EndpointCase("Tool-Arguments", 202, "POST", "/api/aiden/v1/chats/chat-private/turns") {
                client.startTurn("chat-private", AidenTurnStart(text = "Visible parent text"))
            }
        )

        for (case in cases) {
            server.enqueue(
                MockResponse().setResponseCode(case.status).setBody(
                    """{"futurePublic":{"nested":{"${case.alias}":"private metadata"}}}"""
                )
            )
            try {
                case.call()
                fail("Expected ${case.alias} to be rejected for ${case.method} ${case.path}")
            } catch (error: AidenRemoteContractException.UnsafePayloadField) {
                assertEquals(case.alias, error.field)
            }
            val request = server.takeRequest()
            assertEquals(case.method, request.method)
            assertEquals(case.path, request.path)
        }
    }

    @Test
    fun testCancellingSSECollectorCancelsOkHttpCall() = runBlocking {
        server.enqueue(
            MockResponse()
                .setHeader("Content-Type", "text/event-stream")
                .setBody(": keep-alive\n".repeat(2_000))
                .throttleBody(1, 100, TimeUnit.MILLISECONDS)
                .setResponseCode(200)
        )

        val collector = launch { client.openStream("chat_1", "stream_cancel").collect() }
        yield()
        withTimeout(5_000) {
            while (server.requestCount == 0) delay(10)
        }
        assertEquals("/api/aiden/v1/streams/stream_cancel/events", server.takeRequest().path)
        collector.cancelAndJoin()

        repeat(20) {
            if (httpClient.dispatcher.runningCallsCount() == 0) return@repeat
            delay(25)
        }
        assertEquals(0, httpClient.dispatcher.runningCallsCount())
    }

    @Test
    fun testBotCapabilityCatalogRoutesSavedChoicesToTheirBot() = runBlocking {
        val fixture = javaClass.classLoader!!.getResource("contract.json")!!.readText()
        val catalog = lenientJson.decodeFromString<AidenBotCapabilityCatalog>(
            Json.parseToJsonElement(fixture).jsonObject.getValue("botCapabilityCatalog").toString()
        )
        val disabled = catalog.copy(skillsEnabled = false, skills = catalog.skills.map { it.copy(available = false) })
        val generic = disabled.copy(skills = emptyList())
        server.enqueue(MockResponse().setBody(Json.encodeToString(generic)))
        server.enqueue(MockResponse().setBody(Json.encodeToString(disabled)))

        assertTrue(client.botCapabilityCatalog().skills.isEmpty())
        val genericRequest = server.takeRequest()
        assertEquals("/api/aiden/v1/bot-capabilities", genericRequest.path)

        val targeted = client.botCapabilityCatalog("bot_fixture_01")
        val targetRequest = server.takeRequest()
        assertEquals("GET", targetRequest.method)
        assertEquals("/api/aiden/v1/bot-capabilities?botId=bot_fixture_01", targetRequest.path)
        assertEquals("Bearer test_credential_123", targetRequest.getHeader("Authorization"))
        assertEquals(0L, targetRequest.bodySize)
        assertFalse(targeted.skillsEnabled)
        assertTrue(targeted.skills.isNotEmpty())
        assertEquals(disabled.skills, targeted.skills)
        assertTrue(targeted.skills.all { !it.available })
    }

    @Test
    fun testBotCapabilityCatalogRejectsUnsafeTargetsBeforeSending() = runBlocking {
        for (id in listOf("", "bot&botId=other", "../bot", "bot?extra=true", "a".repeat(161))) {
            try {
                client.botCapabilityCatalog(id)
                fail("Accepted invalid Bot ID: $id")
            } catch (_: sbtbiswas.AidenOnTheGo.protocol.AidenBotContractException) {
                // Validation must precede network access.
            }
        }
        assertEquals(0, server.requestCount)
    }

    @Test
    fun testBotLifecycleAndIfMatchHeaders() = runBlocking {
        // 1. Bot list
        server.enqueue(
            MockResponse().setResponseCode(200).setBody("""
                {"bots":[],"maxBots":256}
            """.trimIndent())
        )
        val bots = client.bots()
        val listRequest = server.takeRequest()
        assertEquals("GET", listRequest.method)
        assertEquals("/api/aiden/v1/bots", listRequest.path)
        assertEquals(0, bots.bots.size)

        // 2. Update bot identity with If-Match
        server.enqueue(
            MockResponse().setResponseCode(200).setBody("""
                {
                    "id": "bot_1", "name": "Renamed Bot", "purpose": "Updated",
                    "instructions": "Be helpful and concise.",
                    "avatar": {"semantic": {"version": 1, "shape": "orb", "color": "sky", "eyes": "wide", "detail": "orbit"}},
                    "health": "ready", "createdAt": "2026-08-24T00:00:00Z", "updatedAt": "2026-08-24T01:00:00Z",
                    "revision": "rev_2",
                    "access": {"botId": "bot_1", "accessMode": "full", "revision": "pol_1", "policyEpoch": "epoch_1", "summary": "Full access"}
                }
            """.trimIndent())
        )
        val patch = AidenBotIdentityPatch(name = "Renamed Bot", purpose = "Updated")
        client.updateBotIdentity("bot_1", "rev_1", patch)
        val patchRequest = server.takeRequest()
        assertEquals("PATCH", patchRequest.method)
        assertEquals("/api/aiden/v1/bots/bot_1", patchRequest.path)
        assertEquals("rev_1", patchRequest.getHeader("If-Match"))

        // 3. Put bot avatar with If-Match & Idempotency-Key
        server.enqueue(
            MockResponse().setResponseCode(200).setBody("""
                {
                    "assetRevision": "avatar_rev_1",
                    "mimeType": "image/png",
                    "width": 512,
                    "height": 512,
                    "byteSize": 1024
                }
            """.trimIndent())
        )
        val upload = AidenBotAvatarUpload(mimeType = AidenBotAvatarUploadMimeType.PNG, data = "iVBORw0KGgo=")
        val uploadKey = UUID.randomUUID()
        client.putBotAvatar("bot_1", "rev_2", upload, uploadKey)
        val uploadRequest = server.takeRequest()
        assertEquals("PUT", uploadRequest.method)
        assertEquals("/api/aiden/v1/bots/bot_1/avatar", uploadRequest.path)
        assertEquals("rev_2", uploadRequest.getHeader("If-Match"))
        assertEquals(uploadKey.toString().lowercase(), uploadRequest.getHeader("Idempotency-Key"))

        // 4. Delete bot avatar with If-Match
        server.enqueue(
            MockResponse().setResponseCode(200).setBody("""
                {
                    "id": "bot_1", "name": "Renamed Bot", "purpose": "Updated",
                    "instructions": "Be helpful and concise.",
                    "avatar": {"semantic": {"version": 1, "shape": "orb", "color": "sky", "eyes": "wide", "detail": "orbit"}},
                    "health": "ready", "createdAt": "2026-08-24T00:00:00Z", "updatedAt": "2026-08-24T01:00:00Z",
                    "revision": "rev_3",
                    "access": {"botId": "bot_1", "accessMode": "full", "revision": "pol_1", "policyEpoch": "epoch_1", "summary": "Full access"}
                }
            """.trimIndent())
        )
        client.deleteBotAvatar("bot_1", "rev_2")
        val deleteRequest = server.takeRequest()
        assertEquals("DELETE", deleteRequest.method)
        assertEquals("/api/aiden/v1/bots/bot_1/avatar", deleteRequest.path)
        assertEquals("rev_2", deleteRequest.getHeader("If-Match"))
    }

    @Test
    fun testCredentialRevocationHandling() = runBlocking {
        server.enqueue(
            MockResponse().setResponseCode(401).setBody("""
                {
                    "error": {
                        "code": "credential_revoked",
                        "message": "Pair this device again.",
                        "requestId": "req_revoked_1",
                        "retryable": false
                    }
                }
            """.trimIndent())
        )

        try {
            client.workspaces()
            fail("Expected credential revoked exception")
        } catch (e: AidenRemoteClientException.Server) {
            assertEquals(401, e.statusCode)
            assertEquals(AidenRemoteErrorCode.CREDENTIAL_REVOKED, e.body.code)
            assertFalse(e.message?.contains("test_credential_123") == true)
        }
    }

    @Test
    fun testUsageEndpoint() = runBlocking {
        server.enqueue(
            MockResponse().setResponseCode(200).setBody("""
                {
                    "range": "30d",
                    "startDate": "2026-07-25",
                    "endDate": "2026-08-24",
                    "totals": {
                        "requests": 15,
                        "completedRequests": 15,
                        "failedRequests": 0,
                        "cancelledRequests": 0,
                        "reportedTokenRequests": 15,
                        "unmeteredRequests": 0,
                        "localRequests": 0,
                        "costedRequests": 15,
                        "unpricedHostedRequests": 0,
                        "hostedCostUsd": 0.45,
                        "activeDays": 5,
                        "currentStreak": 2,
                        "longestStreak": 3,
                        "tokens": {
                            "input": 1500,
                            "output": 500,
                            "cacheRead": 100,
                            "cacheWrite": 50,
                            "cacheWrite1h": 0,
                            "reasoning": 200,
                            "total": 2350
                        }
                    },
                    "days": [],
                    "models": []
                }
            """.trimIndent())
        )

        val usage = client.usage()
        val recorded = server.takeRequest()
        assertEquals("GET", recorded.method)
        assertEquals("/api/aiden/v1/usage?range=30d", recorded.path)
        assertEquals("30d", usage.range)
        assertEquals(15, usage.totals.requests)
        assertEquals(2350, usage.totals.tokens.total)
    }

    @Test
    fun testMacSpeechStatusDecodesSixModelsWithAdditiveFieldsAndVerifyPhase() = runBlocking {
        server.enqueue(MockResponse().setResponseCode(200).setBody("""
            {
              "engine":{"ready":true,"error":null},
              "selectedModelId":"parakeet-v3",
              "models":[
              {"id":"parakeet-v3","name":"Parakeet TDT 0.6B v3","description":"Fast and accurate across 25 European languages.","sizeLabel":"487 MB","quant":"int8","languagesLabel":"25 languages","accuracy":0.88,"speed":0.79,"recommended":true,"installed":true,"languages":["bg","hr","cs"],"capabilities":{"autoDetect":true,"languageHint":false,"translateToEnglish":false,"maxWindowSeconds":null},"license":{"name":"CC-BY-4.0 (NVIDIA)","url":"https://creativecommons.org/licenses/by/4.0/"}},
              {"id":"parakeet-v2","name":"Parakeet TDT 0.6B v2","description":"English only, and the most accurate model for English.","sizeLabel":"482 MB","quant":"int8","languagesLabel":"English","accuracy":0.89,"speed":0.85,"recommended":false,"installed":false,"languages":["en"],"capabilities":{"autoDetect":false,"languageHint":false,"translateToEnglish":false,"maxWindowSeconds":null},"license":{"name":"CC-BY-4.0 (NVIDIA)","url":"https://creativecommons.org/licenses/by/4.0/"}},
              {"id":"canary-180m-flash","name":"Canary 180M Flash","description":"Small and very fast. English, German, Spanish and French, with translation to English.","sizeLabel":"154 MB","quant":"int8","languagesLabel":"English, German, Spanish, French","accuracy":0.88,"speed":0.98,"recommended":false,"installed":false,"languages":["en","de","es","fr"],"capabilities":{"autoDetect":false,"languageHint":true,"translateToEnglish":true,"maxWindowSeconds":null},"license":{"name":"CC-BY-4.0 (NVIDIA)","url":"https://creativecommons.org/licenses/by/4.0/"}},
              {"id":"whisper-turbo","name":"Whisper Large v3 Turbo","description":"Broadest language coverage. Slower than the others.","sizeLabel":"564 MB","quant":"int8","languagesLabel":"99 languages","accuracy":0.88,"speed":0.35,"recommended":false,"installed":false,"languages":["en","zh","de"],"capabilities":{"autoDetect":true,"languageHint":true,"translateToEnglish":false,"maxWindowSeconds":30},"license":{"name":"MIT (OpenAI Whisper)","url":"https://github.com/openai/whisper/blob/main/LICENSE"},"download":{"id":"whisper-turbo","percentage":90,"phase":"verify","status":"downloading"}},
              {"id":"sense-voice","name":"SenseVoice Small","description":"Fast Chinese, Cantonese, English, Japanese and Korean.","sizeLabel":"163 MB","quant":"int8","languagesLabel":"Chinese, Cantonese, English, Japanese, Korean","accuracy":0.81,"speed":0.98,"recommended":false,"installed":false,"languages":["zh","yue","en","ja","ko"],"capabilities":{"autoDetect":true,"languageHint":true,"translateToEnglish":false,"maxWindowSeconds":30},"license":{"name":"FunASR Model License 1.1","url":"https://github.com/modelscope/FunASR/blob/main/MODEL_LICENSE","attribution":"SenseVoice Small, Alibaba FunAudioLLM"}},
              {"id":"moonshine-base-en","name":"Moonshine Base","description":"Tiny English model for computers with little free memory.","sizeLabel":"111 MB","quant":"int8","languagesLabel":"English","accuracy":0.8,"speed":0.99,"recommended":false,"installed":false,"languages":["en"],"capabilities":{"autoDetect":false,"languageHint":false,"translateToEnglish":false,"maxWindowSeconds":30},"license":{"name":"MIT (Moonshine English models)","url":"https://github.com/moonshine-ai/moonshine/blob/main/LICENSE"}}
            ],
              "input":{"encoding":"pcm_s16le","sampleRate":16000,"channels":1,"maximumSeconds":60,"partialResults":false}
            }
        """.trimIndent()))
        val status = client.speechStatus()
        assertEquals(6, status.models.size)
        assertEquals("487 MB", status.models.first().sizeLabel)
        val whisper = status.models.single { it.id == "whisper-turbo" }
        assertEquals("verify", whisper.download?.phase)
        assertEquals(90, whisper.download?.percentage)
        assertNull(status.models.first().download)
    }

    @Test
    fun testMacSpeechStatusAndTranscriptionContract() = runBlocking {
        server.enqueue(MockResponse().setResponseCode(200).setBody("""
            {
              "engine":{"ready":true,"error":null},
              "selectedModelId":"parakeet-v3",
              "models":[{
                "id":"parakeet-v3","name":"Parakeet","description":"Local speech",
                "sizeLabel":"620 MB","languagesLabel":"25 languages",
                "recommended":true,"installed":true
              }],
              "input":{"encoding":"pcm_s16le","sampleRate":16000,"channels":1,"maximumSeconds":60,"partialResults":false}
            }
        """.trimIndent()))
        val status = client.speechStatus()
        assertTrue(status.engine.ready)
        assertFalse(status.input.partialResults)
        assertEquals("/api/aiden/v1/speech", server.takeRequest().path)

        server.enqueue(MockResponse().setResponseCode(200).setBody(
            """{"text":"Hello from the Mac","modelId":"parakeet-v3"}"""
        ))
        val result = client.transcribeSpeech("AAA=", "parakeet-v3")
        val request = server.takeRequest()
        assertEquals("POST", request.method)
        assertEquals("/api/aiden/v1/speech/transcriptions", request.path)
        assertNull(request.getHeader("Content-Encoding"))
        assertTrue(request.body.readUtf8().contains("\"encoding\":\"pcm_s16le\""))
        assertEquals("Hello from the Mac", result.text)
    }

    @Test
    fun speechTranscriptionGzipsOnlyAfterServerAdvertisesSupport() = runBlocking {
        server.enqueue(MockResponse().setBody("""{"protocolVersion":1,"instanceId":"test_instance","name":"Home","appVersion":"1","capabilities":["server:read","chat:write"],"serverCapabilities":["server:read","chat:write"],"connectionMode":"lan","serverTime":"2026-10-18T00:00:00Z","features":["speech-request-gzip-v1"]}"""))
        assertEquals("Home", client.server().name)
        assertEquals("/api/aiden/v1/server", server.takeRequest().path)

        val pcmBase64 = Base64.getEncoder().encodeToString(ByteArray(32_000))
        server.enqueue(MockResponse().setBody("""{"text":"Hello","modelId":"parakeet-v3"}"""))
        assertEquals("Hello", client.transcribeSpeech(pcmBase64, "parakeet-v3").text)
        val request = server.takeRequest()
        assertEquals("gzip", request.getHeader("Content-Encoding"))
        assertEquals("application/json", request.getHeader("Content-Type"))
        val compressed = request.body.readByteArray()
        assertEquals(0x1f, compressed[0].toInt() and 0xff)
        assertEquals(0x8b, compressed[1].toInt() and 0xff)
        assertTrue(compressed.size < pcmBase64.length)
        val decoded = GZIPInputStream(compressed.inputStream()).bufferedReader().use { it.readText() }
        val body = Json.parseToJsonElement(decoded).jsonObject
        assertEquals(pcmBase64, body["pcmBase64"]?.jsonPrimitive?.content)
        assertEquals("pcm_s16le", body["encoding"]?.jsonPrimitive?.content)
        assertEquals("parakeet-v3", body["modelId"]?.jsonPrimitive?.content)
    }

    @Test
    fun testAttachmentContentUsesAuthenticatedBoundedImageRequest() = runBlocking {
        val png = Base64.getDecoder().decode(
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="
        )
        server.enqueue(
            MockResponse()
                .setResponseCode(200)
                .setHeader("Content-Type", "image/png")
                .setBody(okio.Buffer().write(png))
        )

        val content = client.attachmentContent("chat-1", "image-1")
        val request = server.takeRequest()
        assertArrayEquals(png, content.data)
        assertEquals("image/png", content.mimeType)
        assertEquals("/api/aiden/v1/chats/chat-1/attachments/image-1/content", request.path)
        assertEquals("image/jpeg, image/png", request.getHeader("Accept"))
        assertEquals("Bearer test_credential_123", request.getHeader("Authorization"))
    }

    @Test
    fun testAttachmentContentRejectsUnsupportedMimeAndOversizedBodies() = runBlocking {
        val diagnostics = mutableListOf<AidenDiagnosticRecord>()
        AidenDiagnostics.testSink = { diagnostics += it }
        try {
        server.enqueue(
            MockResponse().setResponseCode(200).setHeader("Content-Type", "image/gif").setBody("GIF89a")
        )
        assertThrows(AidenRemoteClientException.InvalidResponse::class.java) {
            runBlocking { client.attachmentContent("chat-1", "gif-1") }
        }

        server.enqueue(
            MockResponse()
                .setResponseCode(200)
                .setHeader("Content-Type", "image/png")
                .setBody("x")
                .setHeader("Content-Length", AidenAttachmentImageValidation.MAXIMUM_BYTES + 1)
        )
        assertThrows(AidenRemoteClientException.InvalidResponse::class.java) {
            runBlocking { client.attachmentContent("chat-1", "large-1") }
        }
        assertEquals(2, diagnostics.count { it.event == AidenDiagnosticEvent.CONTRACT_REJECTED })
        } finally {
            AidenDiagnostics.testSink = null
        }
        Unit
    }

    @Test
    fun testRequestCancellationIsRecordedExactlyOnceAndNeverAsFailure() = runBlocking {
        val diagnostics = mutableListOf<AidenDiagnosticRecord>()
        AidenDiagnostics.testSink = { diagnostics += it }
        try {
            server.enqueue(MockResponse().setSocketPolicy(SocketPolicy.NO_RESPONSE))
            val request = launch(Dispatchers.IO) { client.server() }
            assertNotNull(server.takeRequest(2, TimeUnit.SECONDS))
            request.cancelAndJoin()
            assertEquals(diagnostics.map { it.message() }.joinToString(), 1, diagnostics.count {
                it.event == AidenDiagnosticEvent.REQUEST_FAILED &&
                    it.outcome == AidenDiagnosticOutcome.CANCELLED
            })
            assertEquals(0, diagnostics.count {
                it.event == AidenDiagnosticEvent.REQUEST_FAILED &&
                    it.outcome == AidenDiagnosticOutcome.FAILED
            })
        } finally {
            AidenDiagnostics.testSink = null
        }
    }

    @Test
    fun testCancellationDuringResponseBodyReadReleasesCallWithoutFailureDiagnostic() = runBlocking {
        val bodyStarted = CompletableDeferred<Unit>()
        val callReleased = CompletableDeferred<Unit>()
        val callCancelled = AtomicBoolean(false)
        val transport = httpClient.newBuilder()
            .readTimeout(4, TimeUnit.SECONDS)
            .addNetworkInterceptor { chain ->
                val response = chain.proceed(chain.request())
                val body = response.body!!
                val source = object : ForwardingSource(body.source()) {
                    override fun read(sink: okio.Buffer, byteCount: Long): Long {
                        bodyStarted.complete(Unit)
                        return super.read(sink, byteCount)
                    }
                }.buffer()
                response.newBuilder().body(object : ResponseBody() {
                    override fun contentType() = body.contentType()
                    override fun contentLength() = body.contentLength()
                    override fun source() = source
                }).build()
            }
            .eventListener(object : EventListener() {
                override fun canceled(call: Call) { callCancelled.set(true) }
                override fun callFailed(call: Call, ioe: java.io.IOException) { callReleased.complete(Unit) }
                override fun callEnd(call: Call) { callReleased.complete(Unit) }
            })
            .build()
        val slowClient = AidenRemoteClient(client.endpoint, client.credential, transport)
        val diagnostics = java.util.Collections.synchronizedList(mutableListOf<AidenDiagnosticRecord>())
        AidenDiagnostics.testSink = { diagnostics += it }
        server.enqueue(
            MockResponse().setBody(
                """{"protocolVersion":1,"instanceId":"test_instance","name":"Test Mac","capabilities":[],"appVersion":"1.0.0","connectionMode":"lan","serverTime":"2026-08-24T00:00:00Z"}"""
            ).setBodyDelay(3, TimeUnit.SECONDS)
        )
        val request = launch(Dispatchers.IO) { slowClient.server() }
        try {
            withTimeout(2_000) { bodyStarted.await() }
            withTimeout(1_000) {
                request.cancelAndJoin()
                callReleased.await()
            }
            assertTrue("Cancellation must reach the transport after headers", callCancelled.get())
            assertEquals(1, diagnostics.count {
                it.event == AidenDiagnosticEvent.REQUEST_FAILED && it.outcome == AidenDiagnosticOutcome.CANCELLED
            })
            assertEquals(0, diagnostics.count { it.outcome == AidenDiagnosticOutcome.FAILED })
        } finally {
            request.cancelAndJoin()
            AidenDiagnostics.testSink = null
        }
    }

    @Test
    fun testFiveStalledBodiesDoNotBlockAnotherRequestToTheSameHost() = runBlocking {
        val allBodiesStarted = CompletableDeferred<Unit>()
        val started = java.util.concurrent.atomic.AtomicInteger()
        val closed = java.util.concurrent.atomic.AtomicInteger()
        val transport = httpClient.newBuilder()
            .readTimeout(4, TimeUnit.SECONDS)
            .addNetworkInterceptor { chain ->
                val response = chain.proceed(chain.request())
                if (response.header("X-Stalled-Body") == null) return@addNetworkInterceptor response
                val body = response.body!!
                val source = object : ForwardingSource(body.source()) {
                    private var hasStarted = false
                    override fun read(sink: okio.Buffer, byteCount: Long): Long {
                        if (!hasStarted) {
                            hasStarted = true
                            if (started.incrementAndGet() == 5) allBodiesStarted.complete(Unit)
                        }
                        return super.read(sink, byteCount)
                    }
                    override fun close() {
                        closed.incrementAndGet()
                        super.close()
                    }
                }.buffer()
                response.newBuilder().body(object : ResponseBody() {
                    override fun contentType() = body.contentType()
                    override fun contentLength() = body.contentLength()
                    override fun source() = source
                }).build()
            }.build()
        assertEquals(5, transport.dispatcher.maxRequestsPerHost)
        val concurrentClient = AidenRemoteClient(client.endpoint, client.credential, transport)
        val body = """{"protocolVersion":1,"instanceId":"test_instance","name":"Test Mac","capabilities":[],"appVersion":"1.0.0","connectionMode":"lan","serverTime":"2026-08-24T00:00:00Z"}"""
        repeat(5) {
            server.enqueue(MockResponse().setHeader("X-Stalled-Body", "true")
                .setBody(body).setBodyDelay(3, TimeUnit.SECONDS))
        }
        val stalled = List(5) { launch(Dispatchers.IO) { concurrentClient.server() } }
        try {
            withTimeout(2_000) { allBodiesStarted.await() }
            server.enqueue(MockResponse().setBody(body))
            val fast = withTimeout(1_000) { concurrentClient.server() }
            assertEquals("Test Mac", fast.name)
            assertTrue("The slow bodies must still be pending", stalled.all { it.isActive })
        } finally {
            stalled.forEach { it.cancel() }
            stalled.forEach { it.join() }
        }
        assertEquals("All cancelled bodies must close", 5, closed.get())
    }

    @Test
    fun testDeclaredOversizedResponseClosesBodyBeforeRejectingPayload() = runBlocking {
        val bodyClosed = AtomicBoolean(false)
        val transport = httpClient.newBuilder().addInterceptor { chain ->
            val response = chain.proceed(chain.request())
            val originalBody = response.body!!
            val trackedSource = object : ForwardingSource(originalBody.source()) {
                override fun close() {
                    bodyClosed.set(true)
                    super.close()
                }
            }.buffer()
            response.newBuilder().body(object : ResponseBody() {
                override fun contentType() = originalBody.contentType()
                override fun contentLength() = Long.MAX_VALUE
                override fun source() = trackedSource
            }).build()
        }.build()
        val boundedClient = AidenRemoteClient(client.endpoint, client.credential, transport)
        server.enqueue(MockResponse().setBody("{}"))
        try {
            boundedClient.updateDeviceCapabilities(listOf(AidenRemoteCapability.TASKS_READ))
            fail("Expected declared oversized response to be rejected")
        } catch (_: AidenRemoteContractException.PayloadTooLarge) {
            assertTrue("Rejected bodies must release their connection", bodyClosed.get())
        }
    }

    @Test
    fun testHeaderTransportFailureIsRecordedExactlyOnce() = runBlocking {
        val diagnostics = mutableListOf<AidenDiagnosticRecord>()
        AidenDiagnostics.testSink = { diagnostics += it }
        try {
            server.enqueue(MockResponse().setSocketPolicy(SocketPolicy.DISCONNECT_AT_START))
            assertThrows(Exception::class.java) { runBlocking { client.server() } }
            assertEquals(1, diagnostics.count {
                it.event == AidenDiagnosticEvent.REQUEST_FAILED &&
                    it.outcome == AidenDiagnosticOutcome.FAILED
            })
            assertEquals(0, diagnostics.count {
                it.event == AidenDiagnosticEvent.REQUEST_FAILED &&
                    it.outcome == AidenDiagnosticOutcome.CANCELLED
            })
        } finally {
            AidenDiagnostics.testSink = null
        }
    }

    @Test
    fun testApiBodyDisconnectIsRecordedExactlyOnceAsConnectionFailure() = runBlocking {
        val diagnostics = mutableListOf<AidenDiagnosticRecord>()
        AidenDiagnostics.testSink = { diagnostics += it }
        try {
            server.enqueue(
                MockResponse().setBody("x".repeat(64 * 1024))
                    .setSocketPolicy(SocketPolicy.DISCONNECT_DURING_RESPONSE_BODY)
            )
            assertThrows(java.io.IOException::class.java) { runBlocking { client.server() } }
            assertEquals(1, diagnostics.count {
                it.area == AidenDiagnosticArea.CONNECTION &&
                    it.event == AidenDiagnosticEvent.REQUEST_FAILED &&
                    it.outcome == AidenDiagnosticOutcome.FAILED
            })
            assertEquals(0, diagnostics.count { it.event == AidenDiagnosticEvent.CONTRACT_REJECTED })
        } finally {
            AidenDiagnostics.testSink = null
        }
    }

    @Test
    fun testAttachmentBodyDisconnectIsRecordedExactlyOnceAsConnectionFailure() = runBlocking {
        val diagnostics = mutableListOf<AidenDiagnosticRecord>()
        AidenDiagnostics.testSink = { diagnostics += it }
        try {
            server.enqueue(
                MockResponse()
                    .setResponseCode(200)
                    .setHeader("Content-Type", "image/png")
                    .setBody("x".repeat(64 * 1024))
                    .setSocketPolicy(SocketPolicy.DISCONNECT_DURING_RESPONSE_BODY)
            )
            assertThrows(Exception::class.java) {
                runBlocking { client.attachmentContent("chat-1", "disconnected-1") }
            }
            assertEquals(1, diagnostics.count {
                it.area == AidenDiagnosticArea.CONNECTION &&
                    it.event == AidenDiagnosticEvent.REQUEST_FAILED &&
                    it.outcome == AidenDiagnosticOutcome.FAILED &&
                    it.code == AidenDiagnosticCode.NETWORK
            })
            assertEquals(0, diagnostics.count {
                it.event == AidenDiagnosticEvent.CONTRACT_REJECTED
            })
        } finally {
            AidenDiagnostics.testSink = null
        }
    }

    // --- Contract revision 24: runs started on the Mac or by the scheduler ---

    @Test
    fun testPhoneRunCapabilitiesAreNegotiableButNeverInventedByTheMac() = runBlocking {
        server.enqueue(MockResponse().setResponseCode(200).setBody(
            """{"capabilities":["chat:read","chat:write","bot:read","bot:write","runs:observe","runs:control"]}"""
        ))
        server.enqueue(MockResponse().setResponseCode(200).setBody(
            """{"capabilities":["chat:read","chat:write","bot:read","bot:write","runs:observe","runs:admin"]}"""
        ))

        val granted = client.updateDeviceCapabilities(
            listOf(AidenRemoteCapability.RUNS_OBSERVE, AidenRemoteCapability.RUNS_CONTROL)
        )
        assertTrue(granted.containsAll(AidenRemoteCapability.PHONE_RUNS))
        assertEquals(
            listOf("runs:observe", "runs:control"),
            Json.parseToJsonElement(server.takeRequest().body.readUtf8()).jsonObject
                .getValue("accepts").jsonArray.map { it.jsonPrimitive.content }
        )

        val failure = runCatching {
            client.updateDeviceCapabilities(listOf(AidenRemoteCapability.RUNS_OBSERVE))
        }.exceptionOrNull()
        assertNotNull("An unknown grant in the response must be rejected.", failure)
    }

    @Test
    fun testForeignRunControlUsesRunScopedRoutesBodiesAndIdempotencyKeys() = runBlocking {
        server.enqueue(MockResponse().setResponseCode(202).setBody(
            """{"runId":"run-1","chatId":"chat-1","state":"running","cancelRequested":true}"""
        ))
        server.enqueue(MockResponse().setResponseCode(200).setBody(
            """{"runId":"run-1","approvalId":"approval-1","decision":"allow","scope":"chat","resolvedAt":"2026-10-05T10:00:00.000Z"}"""
        ))
        server.enqueue(MockResponse().setResponseCode(200).setBody(
            """{"runId":"run-1","approvalId":"approval-1","decision":"deny","resolvedAt":"2026-10-05T10:00:00.000Z"}"""
        ))
        server.enqueue(MockResponse().setResponseCode(200).setBody(
            """{"runId":"run-1","promptId":"prompt-1","outcome":"answered","resolvedAt":"2026-10-05T10:00:00.000Z"}"""
        ))
        server.enqueue(MockResponse().setResponseCode(409).setBody(
            """{"error":{"code":"approval_resolved","message":"Another controller already resolved this approval.","requestId":"r1","retryable":false,"details":{"decision":"allow","resolvedAt":"2026-10-05T10:00:00.000Z"}}}"""
        ))

        val cancelKey = UUID.randomUUID()
        assertTrue(client.cancelRun("run-1", cancelKey).cancelRequested)
        assertEquals(AidenApprovalScope.CHAT, client.respondToRunApproval("run-1", "approval-1", AidenApprovalDecision.ALLOW, AidenApprovalScope.CHAT).scope)
        assertEquals(AidenApprovalDecision.DENY, client.respondToRunApproval("run-1", "approval-1", AidenApprovalDecision.DENY, AidenApprovalScope.ALWAYS).decision)
        assertEquals("answered", client.respondToRunQuestion("run-1", "prompt-1", AidenQuestionRespondRequest(cancelled = true, answers = emptyList()), UUID.randomUUID()).outcome)

        val requests = (0 until 4).map { server.takeRequest() }
        assertEquals(
            listOf(
                "/api/aiden/v1/runs/run-1/cancel",
                "/api/aiden/v1/runs/run-1/approvals/approval-1/respond",
                "/api/aiden/v1/runs/run-1/approvals/approval-1/respond",
                "/api/aiden/v1/runs/run-1/questions/prompt-1/respond"
            ),
            requests.map { it.path }
        )
        assertTrue(requests.all { it.method == "POST" })
        assertEquals(cancelKey.toString().lowercase(), requests[0].getHeader("Idempotency-Key"))
        assertTrue(requests.all { request ->
            val key = request.getHeader("Idempotency-Key") ?: return@all false
            key == key.lowercase() && runCatching { UUID.fromString(key) }.isSuccess
        })
        assertEquals(emptyMap<String, Any>(), Json.parseToJsonElement(requests[0].body.readUtf8()).jsonObject)
        assertEquals("chat", Json.parseToJsonElement(requests[1].body.readUtf8()).jsonObject.getValue("scope").jsonPrimitive.content)
        // A deny never carries a remembered scope.
        assertEquals(setOf("decision"), Json.parseToJsonElement(requests[2].body.readUtf8()).jsonObject.keys)

        try {
            client.respondToRunApproval("run-1", "approval-2", AidenApprovalDecision.ALLOW)
            fail("A loser must surface the first-responder conflict.")
        } catch (error: AidenRemoteClientException.Server) {
            assertEquals("Answered on Mac: allowed", AidenForeignRunResolution.loser(error)?.notice)
        }
    }

    @Test
    fun bothRunFeedsRequestCheckpointWithoutChangingTheirCursorOrIdentity() = runBlocking {
        val wire = contractFixture().getValue("runCheckpoint")
        for (knownRun in listOf(false, true)) {
            server.enqueue(MockResponse().setResponseCode(200).setHeader("Content-Type", "text/event-stream")
                .setBody("id: 90\nevent: snapshot\ndata: $wire\n\n"))
            val events = (if (knownRun) client.runEvents("run-1", after = 89) else client.currentRunEvents("chat-1")).toList()
            val request = server.takeRequest()
            assertEquals("1", request.getHeader("Aiden-Run-Checkpoint"))
            assertEquals(if (knownRun) "/api/aiden/v1/runs/run-1/events?after=89" else "/api/aiden/v1/chats/chat-1/runs/current/events", request.path)
            assertEquals(if (knownRun) "89" else null, request.getHeader("Last-Event-ID"))
            assertEquals(listOf("run-1"), events.map { it.runId })
            assertEquals("Checked the build.", (events.single().kind as AidenRemoteRunEvent.Kind.Snapshot).snapshot.replyText)
        }
    }

    @Test
    fun testCurrentRunStreamAttachesToOneExternallyStartedRun() = runBlocking {
        fun frame(run: String, sequence: Int, type: String, payload: String): String =
            "id: $sequence\nevent: $type\ndata: {\"protocolVersion\":1,\"streamId\":\"$run\",\"sequence\":$sequence,\"timestamp\":\"2026-10-05T10:00:0${sequence}Z\",\"type\":\"$type\",\"terminal\":false,\"payload\":$payload}\n\n"
        val started = frame("run-mac", 1, "run.started", """{"runId":"run-mac","chatId":"chat-1","origin":"scheduler"}""")
        val text = frame("run-mac", 2, "text_delta", """{"text":"From the Mac"}""")
        server.enqueue(MockResponse().setResponseCode(200).setHeader("Content-Type", "text/event-stream").setBody(started + text))
        server.enqueue(
            MockResponse().setResponseCode(200).setHeader("Content-Type", "text/event-stream")
                .setBody(started + text + frame("run-other", 3, "text_delta", """{"text":"x"}"""))
        )

        val events = client.currentRunEvents("chat-1").toList()
        assertEquals(listOf("run-mac", "run-mac"), events.map { it.runId })
        assertEquals(AidenRemoteRunEvent.Kind.Started("chat-1", "scheduler"), events.first().kind)
        val request = server.takeRequest()
        assertEquals("GET", request.method)
        assertEquals("/api/aiden/v1/chats/chat-1/runs/current/events", request.path)

        // A frame naming another run cannot slip into the attached run's feed.
        val received = mutableListOf<AidenRemoteRunEvent>()
        try {
            client.currentRunEvents("chat-1").collect { received.add(it) }
            fail("A second run identity must end the stream.")
        } catch (_: AidenRemoteContractException.InvalidStreamIdentity) {
        }
        assertEquals(2, received.size)
    }

    private fun contractFixture(): kotlinx.serialization.json.JsonObject = Json.parseToJsonElement(
        javaClass.classLoader!!.getResource("contract.json")!!.readText()
    ).jsonObject

    @Test
    fun testForkWithSummaryPostsTheFixtureRequestAndParsesThePendingFork() = runBlocking {
        val fixture = contractFixture().getValue("chatFork").jsonObject.getValue("fork").jsonObject
        server.enqueue(MockResponse().setResponseCode(201).setBody(fixture.getValue("response").toString()))
        val key = UUID.fromString("00000000-0000-4000-8000-000000000021")

        val result = client.forkChat(
            id = "chat_fixture_source_01",
            revision = "chat_revision_source_7",
            messageId = "message_fixture_source_assistant_01",
            position = AidenChatForkPosition.AFTER,
            withSummary = true,
            summaryFocus = "  the protocol decisions \n",
            idempotencyKey = key
        )
        val request = server.takeRequest()

        assertEquals("POST", request.method)
        assertEquals("/api/aiden/v1/chats/chat_fixture_source_01/fork", request.path)
        assertEquals("chat_revision_source_7", request.getHeader("If-Match"))
        assertEquals(key.toString(), request.getHeader("Idempotency-Key"))
        assertEquals(fixture.getValue("request"), Json.parseToJsonElement(request.body.readUtf8()))

        assertEquals("chat_fixture_fork_01", result.chat.id)
        assertNull(result.prefill)
        val lineage = result.chat.forkedFrom!!
        assertEquals("chat_fixture_source_01", lineage.chatId)
        assertEquals(AidenChatForkPosition.AFTER, lineage.position)
        val summary = lineage.summary!!
        assertEquals(AidenChatForkSummaryState.PENDING, summary.state)
        assertEquals("message_fixture_fork_assistant_01", summary.afterMessageId)
        assertEquals("the protocol decisions", summary.focus)
        assertTrue(summary.holdsTurns)
    }

    @Test
    fun testEditInForkOmitsTheSummaryAndReturnsThePrefill() = runBlocking {
        val fixture = contractFixture().getValue("chatFork").jsonObject.getValue("editFork").jsonObject
        server.enqueue(MockResponse().setResponseCode(201).setBody(fixture.getValue("response").toString()))

        val result = client.forkChat(
            id = "chat_fixture_source_01",
            revision = "chat_revision_source_7",
            messageId = "message_fixture_source_user_02",
            position = AidenChatForkPosition.BEFORE,
            summaryFocus = "ignored without a summary"
        )
        val request = server.takeRequest()

        assertEquals(fixture.getValue("request"), Json.parseToJsonElement(request.body.readUtf8()))
        assertNotNull(UUID.fromString(request.getHeader("Idempotency-Key")))
        assertNull(result.chat.forkedFrom!!.summary)
        assertEquals(AidenChatForkPosition.BEFORE, result.chat.forkedFrom.position)
        val prefill = result.prefill!!
        assertEquals("Now check the error codes.", prefill.text)
        assertEquals(listOf("codes.txt"), prefill.attachments.map { it.name })
    }

    @Test
    fun testForkWithBlankFocusAsksForAnUnfocusedSummary() = runBlocking {
        val response = contractFixture().getValue("chatFork").jsonObject.getValue("fork").jsonObject.getValue("response")
        server.enqueue(MockResponse().setResponseCode(201).setBody(response.toString()))

        client.forkChat(
            "chat_fixture_source_01", "chat_revision_source_7", "message_fixture_source_assistant_01",
            AidenChatForkPosition.AFTER, withSummary = true, summaryFocus = "   "
        )
        val body = Json.parseToJsonElement(server.takeRequest().body.readUtf8()).jsonObject

        assertEquals(Json.parseToJsonElement("{}"), body.getValue("summary"))
    }

    @Test
    fun testForkRejectsAResponseThatIsTheSourceChat() = runBlocking {
        val response = contractFixture().getValue("chatFork").jsonObject.getValue("fork").jsonObject.getValue("response")
        server.enqueue(MockResponse().setResponseCode(201).setBody(response.toString()))

        try {
            client.forkChat("chat_fixture_fork_01", "rev", "message_fixture_source_assistant_01", AidenChatForkPosition.AFTER)
            fail("A fork must be a new chat")
        } catch (_: AidenRemoteClientException.InvalidResponse) {
        }
    }

    @Test
    fun testForkSummaryActionsPostToTheirRoutes() = runBlocking {
        val chatFork = contractFixture().getValue("chatFork").jsonObject
        val forkChat = chatFork.getValue("fork").jsonObject.getValue("response").jsonObject.getValue("chat").toString()
        server.enqueue(MockResponse().setResponseCode(200).setBody(forkChat))
        server.enqueue(MockResponse().setResponseCode(200).setBody(forkChat))
        server.enqueue(MockResponse().setResponseCode(200).setBody(chatFork.getValue("summaryCancel").toString()))

        assertEquals("chat_fixture_fork_01", client.retryForkSummary("chat_fixture_fork_01").id)
        assertEquals("chat_fixture_fork_01", client.skipForkSummary("chat_fixture_fork_01").id)
        assertTrue(client.cancelForkSummary("chat_fixture_fork_01").cancelled)

        val requests = List(3) { server.takeRequest() }
        assertEquals(listOf("POST", "POST", "POST"), requests.map { it.method })
        assertEquals(
            listOf(
                "/api/aiden/v1/chats/chat_fixture_fork_01/fork-summary/retry",
                "/api/aiden/v1/chats/chat_fixture_fork_01/fork-summary/skip",
                "/api/aiden/v1/chats/chat_fixture_fork_01/fork-summary/cancel"
            ),
            requests.map { it.path }
        )
    }

    @Test
    fun testFetchedForkDecodesEverySummaryState() = runBlocking {
        val chatFork = contractFixture().getValue("chatFork").jsonObject
        val forkChat = chatFork.getValue("fork").jsonObject.getValue("response").jsonObject.getValue("chat").jsonObject
        val lineage = forkChat.getValue("forkedFrom").jsonObject
        val pending = lineage.getValue("summary")
        val summaries = listOf(pending) + chatFork.getValue("summaryStates").jsonArray
        for (summary in summaries) {
            val chat = kotlinx.serialization.json.JsonObject(
                forkChat + ("forkedFrom" to kotlinx.serialization.json.JsonObject(lineage + ("summary" to summary)))
            )
            server.enqueue(MockResponse().setResponseCode(200).setBody(chat.toString()))
        }

        val decoded = summaries.map { client.chat("chat_fixture_fork_01").forkedFrom!!.summary!! }

        assertEquals(
            listOf(AidenChatForkSummaryState.PENDING, AidenChatForkSummaryState.READY, AidenChatForkSummaryState.FAILED),
            decoded.map { it.state }
        )
        assertTrue(decoded.all { it.afterMessageId == "message_fixture_fork_assistant_01" })
        assertTrue(decoded.all { it.focus == "the protocol decisions" })
        val (pendingSummary, ready, failed) = decoded
        assertNull(pendingSummary.text)
        assertNull(pendingSummary.error)
        assertEquals("The review settled on revision 21 and kept every route additive.", ready.text)
        assertNull(ready.error)
        assertFalse("A ready summary lets turns through", ready.holdsTurns)
        assertEquals("The summary could not be generated.", failed.error)
        assertNull(failed.text)
        assertTrue("A failed summary holds turns until retried or skipped", failed.holdsTurns)
    }

    @Test
    fun testForkErrorsExplainABusyOrChangedSource() = runBlocking {
        fun errorBody(code: String) =
            """{"error":{"code":"$code","message":"server text","requestId":"request-fork","retryable":false}}"""
        server.enqueue(MockResponse().setResponseCode(409).setBody(errorBody("operation_in_progress")))
        server.enqueue(MockResponse().setResponseCode(409).setBody(errorBody("revision_conflict")))

        val busy = runCatching {
            client.forkChat("chat_fixture_source_01", "rev", "message_fixture_source_assistant_01", AidenChatForkPosition.AFTER)
        }.exceptionOrNull()!!
        val changed = runCatching {
            client.forkChat("chat_fixture_source_01", "rev", "message_fixture_source_assistant_01", AidenChatForkPosition.AFTER)
        }.exceptionOrNull()!!

        assertFalse(AidenChatForkErrors.isRevisionConflict(busy))
        assertEquals("This chat is busy on your computer. Try forking again in a moment.", AidenChatForkErrors.forkMessage(busy))
        assertTrue(AidenChatForkErrors.isRevisionConflict(changed))
        assertEquals(
            "This chat changed on your computer. Check the latest messages and try again.",
            AidenChatForkErrors.forkMessage(changed)
        )
    }

    @Test
    fun testLineageIsOptionalAndSummaryRowsCarryOnlyTheLineage() = runBlocking {
        val fixture = contractFixture()
        // An older Mac's chat has no lineage.
        server.enqueue(MockResponse().setResponseCode(200).setBody(fixture.getValue("chat").toString()))
        val olderChat = client.chat(fixture.getValue("chat").jsonObject.getValue("id").jsonPrimitive.content)
        server.takeRequest()
        assertNull(olderChat.forkedFrom)

        val page = fixture.getValue("chatSummaries").jsonObject
        val rows = page.getValue("summaries").jsonArray
        val forkedRow = kotlinx.serialization.json.JsonObject(
            rows[0].jsonObject + (
                "forkedFrom" to Json.parseToJsonElement(
                    """{"chatId":"chat_fixture_source_01","messageId":"message_fixture_source_user_02","position":"before","at":"2026-08-18T19:06:00.000Z"}"""
                )
            )
        )
        val forkedPage = kotlinx.serialization.json.JsonObject(
            page + ("summaries" to kotlinx.serialization.json.JsonArray(listOf(forkedRow, rows[1])))
        )
        server.enqueue(MockResponse().setResponseCode(200).setBody(forkedPage.toString()))

        val summaries = client.chatSummaryPage().summaries
        assertEquals("chat_fixture_source_01", summaries[0].forkedFrom?.chatId)
        assertEquals(AidenChatForkPosition.BEFORE, summaries[0].forkedFrom?.position)
        assertNull(summaries[1].forkedFrom)
    }
    @Test
    fun legacyInboxReadUsesBoundedWindowAndRejectsChangedSummary() = runBlocking {
        val fixture = contractFixture()
        val page = Json.decodeFromJsonElement<AidenChatSummaryPage>(fixture.getValue("chatSummaries"))
        val row = page.summaries.first().copy(lastAssistantMessageId = null)
        val window = """{"chatId":"${row.id}","revision":"${row.revision}","messages":[{"id":"last-shown","role":"assistant","text":"reply","createdAt":"2026-08-18T19:01:00.000Z"}],"hasOlder":true}"""
        server.enqueue(MockResponse().setBody(window))
        server.enqueue(MockResponse().setBody(fixture.getValue("chatSummaries").toString()))
        server.enqueue(MockResponse().setResponseCode(204))
        client.markInboxRead(row, supportsMessagesWindow = true)
        assertEquals("/api/aiden/v1/chats/${row.id}/messages?limit=1", server.takeRequest().path)
        assertTrue(server.takeRequest().path!!.startsWith("/api/aiden/v1/chat-summaries"))
        val read = server.takeRequest()
        assertEquals("last-shown", Json.parseToJsonElement(read.body.readUtf8()).jsonObject["throughMessageId"]!!.jsonPrimitive.content)

        val rows = fixture.getValue("chatSummaries").jsonObject.getValue("summaries").jsonArray.toMutableList()
        rows[0] = kotlinx.serialization.json.JsonObject(rows[0].jsonObject + ("revision" to kotlinx.serialization.json.JsonPrimitive("rev_XXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX")))
        val changed = kotlinx.serialization.json.JsonObject(fixture.getValue("chatSummaries").jsonObject + ("summaries" to kotlinx.serialization.json.JsonArray(rows)))
        server.enqueue(MockResponse().setBody(window))
        server.enqueue(MockResponse().setBody(changed.toString()))
        assertTrue(runCatching { client.markInboxRead(row, supportsMessagesWindow = true) }.isFailure)
        server.takeRequest()
        server.takeRequest()
        assertNull(server.takeRequest(100, TimeUnit.MILLISECONDS))
    }

    @Test
    fun streamSnapshotReasonsDecodeSharedFixtureRejectInvalidReasonsAndNegotiateSolo() = runBlocking {
        val fixture = contractFixture()
        assertEquals(77, fixture.getValue("contractRevision").jsonPrimitive.int)
        val section = fixture.getValue("streamRecovery").jsonObject
        assertEquals("stream:snapshot-reasons", section.getValue("capability").jsonPrimitive.content)

        val gapEvents = section.getValue("gapEvents").jsonArray.map {
            AidenSSEParser.decodeStreamEvent(it.toString().toByteArray())
        }
        assertEquals(listOf(4097, 4098, 4099), gapEvents.map { it.sequence })
        assertEquals(AidenRemoteEventType.SNAPSHOT, gapEvents[0].type)
        assertEquals("gap", gapEvents[0].payload?.reason)
        assertEquals(4098L, gapEvents[0].payload?.nextSequence)
        assertEquals(AidenRemoteEventType.DONE, gapEvents[2].type)

        val legacy = section.getValue("legacyGapSnapshot").jsonObject
        val decodedLegacy = AidenSSEParser.decodeStreamEvent(legacy.toString().toByteArray())
        assertEquals(AidenRemoteEventType.SNAPSHOT, decodedLegacy.type)
        assertNull(decodedLegacy.payload?.reason)
        assertEquals(4098L, decodedLegacy.payload?.nextSequence)

        val resetEvents = section.getValue("resetEvents").jsonArray.map {
            AidenSSEParser.decodeStreamEvent(it.toString().toByteArray())
        }
        assertEquals("reset", resetEvents[1].payload?.reason)
        assertEquals(3L, resetEvents[1].payload?.nextSequence)

        for (badReason in listOf(JsonPrimitive(""), JsonPrimitive("other"), JsonPrimitive(1), JsonPrimitive(true))) {
            val badPayload = kotlinx.serialization.json.JsonObject(
                section.getValue("gapEvents").jsonArray[0].jsonObject.getValue("payload").jsonObject + ("reason" to badReason)
            )
            val badEvent = kotlinx.serialization.json.JsonObject(
                section.getValue("gapEvents").jsonArray[0].jsonObject + ("payload" to badPayload)
            )
            assertThrows(AidenRemoteContractException::class.java) {
                AidenSSEParser.decodeStreamEvent(badEvent.toString().toByteArray())
            }
        }
        val extraKeyPayload = kotlinx.serialization.json.JsonObject(
            section.getValue("gapEvents").jsonArray[0].jsonObject.getValue("payload").jsonObject + ("extra" to JsonPrimitive(true))
        )
        val extraKeyEvent = kotlinx.serialization.json.JsonObject(
            section.getValue("gapEvents").jsonArray[0].jsonObject + ("payload" to extraKeyPayload)
        )
        assertThrows(AidenRemoteContractException::class.java) {
            AidenSSEParser.decodeStreamEvent(extraKeyEvent.toString().toByteArray())
        }

        // Solo capability negotiation for stream:snapshot-reasons
        val base = listOf(AidenRemoteCapability.SERVER_READ, AidenRemoteCapability.CHAT_READ)
        val withReason = base + AidenRemoteCapability.STREAM_SNAPSHOT_REASONS
        fun mac(caps: List<AidenRemoteCapability>, offers: List<AidenRemoteCapability>) =
            AidenServer(instanceId = "inst_65", name = "Mac", capabilities = caps, serverCapabilities = (caps + offers).distinct())
        fun installation(held: List<AidenRemoteCapability>) = AidenInstallation(
            instanceId = "inst_65", deviceId = "dev_65", name = "Mac",
            endpoint = "https://aiden.test/api/aiden/v1", serverSpkiSha256 = "sha256/test",
            deviceCapabilities = held, serverCapabilities = held, createdAt = Instant.parse("2026-11-18T12:00:00Z")
        )
        val offering = mac(base, listOf(AidenRemoteCapability.STREAM_SNAPSHOT_REASONS))
        assertTrue(aidenTestWouldRequest(offering, installation(base), AidenRemoteCapability.STREAM_SNAPSHOT_REASONS))
        assertFalse(aidenProgressCapabilitiesToRequest(offering, installation(base)).contains(AidenRemoteCapability.STREAM_SNAPSHOT_REASONS))
        assertFalse(aidenTestWouldRequest(mac(base, emptyList()), installation(base), AidenRemoteCapability.STREAM_SNAPSHOT_REASONS))
        assertFalse(aidenTestWouldRequest(mac(withReason, listOf(AidenRemoteCapability.STREAM_SNAPSHOT_REASONS)), installation(withReason), AidenRemoteCapability.STREAM_SNAPSHOT_REASONS))

        val listed = JsonArray(withReason.map { JsonPrimitive(it.rawValue) })
        server.enqueue(MockResponse().setResponseCode(200).setBody("""{"capabilities":$listed}"""))
        server.enqueue(MockResponse().setResponseCode(200).setBody(
            """{"protocolVersion":1,"instanceId":"inst_65","name":"Mac","appVersion":"1.0.0","connectionMode":"lan","serverTime":"2026-11-18T12:00:00.000Z","capabilities":$listed,"serverCapabilities":$listed}"""
        ))
        val granted = requireNotNull(aidenNegotiateForTest(client, offering, installation(base)))
        val ask = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("/api/aiden/v1/device/capabilities", ask.path)
        assertEquals(
            listOf("stream:snapshot-reasons"),
            Json.parseToJsonElement(ask.body.readUtf8()).jsonObject.getValue("accepts").jsonArray.map { it.jsonPrimitive.content }
        )
        assertEquals(withReason, granted.granted)

        server.enqueue(MockResponse().setResponseCode(400).setBody(
            """{"error":{"code":"invalid_request","message":"Unknown capability.","requestId":"req_65","retryable":false}}"""
        ))
        assertNull(aidenNegotiateForTest(client, offering, installation(base)))
    }

    private val lenientJson = Json { ignoreUnknownKeys = true }

    private fun agentSliderFixture(): AidenAgentSliderFixture =
        lenientJson.decodeFromJsonElement(contractFixture().getValue("agentSlider"))

    @Test
    fun agentSliderModelsTurnAndChatDecodeTheSharedFixtureThroughTheClient() = runBlocking {
        val fixture = agentSliderFixture()
        assertEquals(AidenRemoteCapability.CHAT_AGENT_SLIDER, fixture.capability)

        server.enqueue(MockResponse().setResponseCode(200).setBody(fixture.models.toString()))
        val catalog = client.modelCatalog()
        assertEquals("/api/aiden/v1/models", server.takeRequest().path)
        assertEquals("provider_fixture", catalog.defaults["providerId"])
        assertEquals("model_fixture", catalog.defaults["modelId"])
        assertEquals("high", catalog.defaults["thinkingLevel"])
        val slider = requireNotNull(catalog.agentSlider)
        assertEquals(6, slider.stops.size)
        assertEquals("stop_1b2c3d4e", slider.homeStopId)
        assertEquals("Balanced", slider.homeStop.label)
        assertEquals(listOf("Instant", "Balanced", "Deep", "Elsewhere", "Agent", "Choose a model"), slider.stops.map { it.label })
        assertEquals("Fixture Provider", slider.stops[2].providerLabel)
        assertEquals("Fixture Model", slider.stops[2].modelLabel)

        val elsewhere = slider.stops[3]
        assertEquals(AidenAgentSliderAvailability.NOT_SIGNED_IN, elsewhere.availability)
        assertEquals("Other Provider", elsewhere.providerLabel)
        assertEquals("Other Model", elsewhere.modelLabel)
        assertNull("a stop that can't run here names no ids", elsewhere.modelId)
        assertNull(elsewhere.thinkingLevel)
        assertNull("a stop that can't run here sends nothing", elsewhere.turnSelection)
        val agent = slider.stops[4]
        assertEquals(AidenAgentSliderAvailability.COMPUTER_ONLY, agent.availability)
        assertNull(agent.providerLabel)
        assertNull(agent.turnSelection)
        val unassigned = slider.stops[5]
        assertEquals(AidenAgentSliderAvailability.UNASSIGNED, unassigned.availability)
        assertNull(unassigned.modelId)
        assertNull(unassigned.turnSelection)
        assertNull("the quick stop has no level of its own", slider.stops[0].thinkingLevel)

        // The fixture's turn is exactly one ready stop's selection.
        val request = fixture.turnRequest
        val sent = AidenChatModelSelection(request.providerId, request.modelId, request.thinkingLevel)
        assertEquals(listOf("stop_2c3d4e5f"), slider.stops.filter { it.turnSelection == sent }.map { it.id })

        // The phone sends that turn as the fixture spells it, including saveSelection.
        val message = Json.parseToJsonElement(fixture.chat.getValue("messages").jsonArray[0].toString())
        server.enqueue(MockResponse().setResponseCode(202).setBody(
            """{"turnId":"turn_slider_01","streamId":"stream_slider_01","status":"running","message":$message}"""
        ))
        val chatId = fixture.chat.getValue("id").jsonPrimitive.content
        client.startTurn(chatId, request)
        val turn = server.takeRequest()
        assertEquals("/api/aiden/v1/chats/$chatId/turns", turn.path)
        assertEquals(
            contractFixture().getValue("agentSlider").jsonObject.getValue("turnRequest").jsonObject,
            Json.parseToJsonElement(turn.body.readUtf8())
        )

        // The chat afterwards carries the stop's level as its own.
        server.enqueue(MockResponse().setResponseCode(200).setBody(fixture.chat.toString()))
        val chat = client.chat(chatId)
        assertEquals("high", chat.thinkingLevel)
        assertEquals(sent, AidenChatModelSelection(chat.providerId, chat.modelId, chat.thinkingLevel))

        // A messages page carries the same level in its revision-23 metadata.
        val window = kotlinx.serialization.json.JsonObject(
            fixture.chat.filterKeys { it != "id" } +
                ("chatId" to JsonPrimitive(chatId)) + ("hasOlder" to JsonPrimitive(false))
        )
        server.enqueue(MockResponse().setResponseCode(200).setBody(window.toString()))
        assertEquals("high", client.messagesWindow(chatId).chat()?.thinkingLevel)
    }

    @Test
    fun aStopOfUnknownAvailabilityOrLevelCantBeChosenAndTheRestOfTheSliderStays() = runBlocking {
        val models = agentSliderFixture().models
        val slider = models.getValue("agentSlider").jsonObject
        val stops = slider.getValue("stops").jsonArray.mapIndexed { index, stop ->
            when (index) {
                // A level a later host adds: the stop keeps its id and label but can't be chosen.
                0 -> kotlinx.serialization.json.JsonObject(stop.jsonObject + ("thinkingLevel" to JsonPrimitive("turbo")))
                // An availability a later host adds.
                3 -> kotlinx.serialization.json.JsonObject(stop.jsonObject + ("availability" to JsonPrimitive("queued-elsewhere")))
                else -> stop
            }
        }
        server.enqueue(MockResponse().setResponseCode(200).setBody(
            kotlinx.serialization.json.JsonObject(
                models + ("agentSlider" to kotlinx.serialization.json.JsonObject(slider + ("stops" to JsonArray(stops))))
            ).toString()
        ))
        val decoded = requireNotNull(client.modelCatalog().agentSlider)
        assertEquals(6, decoded.stops.size)
        val turbo = decoded.stops[0]
        assertEquals("stop_0a1b2c3d", turbo.id)
        assertEquals("Instant", turbo.label)
        assertEquals(AidenAgentSliderAvailability.UNKNOWN, turbo.availability)
        assertNull("an unknown level is dropped", turbo.thinkingLevel)
        assertNull(turbo.turnSelection)
        assertEquals(AidenAgentSliderAvailability.UNKNOWN, decoded.stops[3].availability)
        assertNull(decoded.stops[3].turnSelection)
        assertEquals(listOf("stop_1b2c3d4e", "stop_2c3d4e5f"), decoded.stops.filter { it.isReady }.map { it.id })
    }

    @Test
    fun agentSliderIsNullFromAnOlderHostOrABrokenSliderAndTheModelListSurvives() = runBlocking {
        val models = agentSliderFixture().models
        server.enqueue(MockResponse().setResponseCode(200).setBody(
            kotlinx.serialization.json.JsonObject(models - "agentSlider").toString()
        ))
        val older = client.modelCatalog()
        assertNull(older.agentSlider)
        assertEquals(listOf("model_fixture_quick", "model_fixture"), older.providers.single().models.map { it.id })

        val slider = models.getValue("agentSlider").jsonObject
        val broken = listOf(
            slider + ("homeStopId" to JsonPrimitive("stop_missing")),
            slider + ("stops" to JsonArray(slider.getValue("stops").jsonArray.take(2))),
            slider + ("stops" to JsonArray(slider.getValue("stops").jsonArray.mapIndexed { index, stop ->
                // An assigned stop that claims to be unassigned breaks the contract.
                if (index == 0) kotlinx.serialization.json.JsonObject(stop.jsonObject + ("availability" to JsonPrimitive("unassigned"))) else stop
            })),
            slider + ("stops" to JsonArray(slider.getValue("stops").jsonArray.mapIndexed { index, stop ->
                // A stop that can't run here never names ids.
                if (index == 4) kotlinx.serialization.json.JsonObject(
                    stop.jsonObject + ("providerId" to JsonPrimitive("provider_fixture")) + ("modelId" to JsonPrimitive("model_fixture"))
                ) else stop
            })),
            slider + ("stops" to JsonArray(slider.getValue("stops").jsonArray.mapIndexed { index, stop ->
                if (index == 2) kotlinx.serialization.json.JsonObject(stop.jsonObject + ("modelLabel" to JsonPrimitive(""))) else stop
            }))
        )
        for (bad in broken) {
            server.enqueue(MockResponse().setResponseCode(200).setBody(
                kotlinx.serialization.json.JsonObject(models + ("agentSlider" to kotlinx.serialization.json.JsonObject(bad))).toString()
            ))
            val catalog = client.modelCatalog()
            assertNull(catalog.agentSlider)
            assertEquals(2, catalog.providers.single().models.size)
        }
    }

    @Test
    fun aChatsOwnThinkingLevelNeedsItsModelAndOlderChatsStillRead() = runBlocking {
        val chat = agentSliderFixture().chat
        val withoutModel = kotlinx.serialization.json.JsonObject(chat - "providerId" - "modelId")
        server.enqueue(MockResponse().setResponseCode(200).setBody(withoutModel.toString()))
        val failure = runCatching { client.chat(chat.getValue("id").jsonPrimitive.content) }.exceptionOrNull()
        assertTrue("a level without its model fails closed, got $failure", failure is AidenRemoteContractException)

        val older = kotlinx.serialization.json.JsonObject(chat - "thinkingLevel")
        server.enqueue(MockResponse().setResponseCode(200).setBody(older.toString()))
        val decoded = client.chat(chat.getValue("id").jsonPrimitive.content)
        assertNull(decoded.thinkingLevel)
        assertEquals("model_fixture", decoded.modelId)
    }

    @Test
    fun agentSliderCapabilityIsAskedForWhenOfferedAndMatchesTheSharedVocabulary() {
        val base = listOf(AidenRemoteCapability.SERVER_READ, AidenRemoteCapability.CHAT_READ, AidenRemoteCapability.CHAT_WRITE)
        val offering = AidenServer(
            instanceId = "inst_66", name = "Mac", capabilities = base,
            serverCapabilities = base + AidenRemoteCapability.CHAT_AGENT_SLIDER
        )
        val installation = AidenInstallation(
            instanceId = "inst_66", deviceId = "dev_66", name = "Mac",
            endpoint = "https://aiden.test/api/aiden/v1", serverSpkiSha256 = "sha256/test",
            deviceCapabilities = base, serverCapabilities = base, createdAt = Instant.parse("2026-11-24T12:00:00Z")
        )
        // Android's turns now carry saveSelection, so the advertised grant is requested.
        assertFalse(aidenProgressCapabilitiesToRequest(offering, installation).contains(AidenRemoteCapability.CHAT_AGENT_SLIDER))
        assertTrue(AidenRemoteCapability.NEGOTIABLE.contains(AidenRemoteCapability.CHAT_AGENT_SLIDER))
        assertTrue(aidenTestWouldRequest(offering, installation, AidenRemoteCapability.CHAT_AGENT_SLIDER))
        assertTrue(AidenRemoteCapability.REQUESTABLE.contains(AidenRemoteCapability.CHAT_AGENT_SLIDER))
        assertEquals(
            setOf(AidenRemoteCapability.PUSH_ALERTS),
            AidenRemoteCapability.ANDROID_REQUEST_EXCLUSIONS
        )
        assertTrue(AidenRemoteCapability.REQUESTABLE.contains(AidenRemoteCapability.LIVE_VOICE))
    }

    @Test
    fun negotiableVocabularyMatchesCanonicalFixtureMembership() {
        val fixture = contractFixture()
        val canonical = fixture.getValue("phoneNegotiableCapabilities").jsonArray
            .map { it.jsonPrimitive.content }.toSet()
        val android = AidenRemoteCapability.NEGOTIABLE.map { it.rawValue }
        assertEquals("Android negotiable vocabulary must have no duplicates", android.size, android.toSet().size)
        assertEquals("Android negotiable vocabulary must match the shared canonical fixture by membership", canonical, android.toSet())
        assertEquals("requestable excludes Android's platform exclusions",
            AidenRemoteCapability.NEGOTIABLE.toSet() - AidenRemoteCapability.ANDROID_REQUEST_EXCLUSIONS,
            AidenRemoteCapability.REQUESTABLE.toSet())
    }

    @Test
    fun seamlessSyncSharedFixtureDecodesAndEnforcesStrictContract() = runBlocking {
        val fixture = contractFixture()
        assertEquals(77, fixture.getValue("contractRevision").jsonPrimitive.int)
        val section = fixture.getValue("seamlessSync").jsonObject

        val capabilities = section.getValue("capabilities").jsonArray.map {
            AidenRemoteCapability(it.jsonPrimitive.content)
        }
        assertEquals(
            listOf(AidenRemoteCapability.INBOX_EVENTS, AidenRemoteCapability.RUNS_PROMPT_SNAPSHOT),
            capabilities
        )
        for (capability in capabilities) {
            assertFalse(AidenRemoteCapability.V1_KNOWN.contains(capability))
            assertTrue(AidenRemoteCapability.NEGOTIABLE.contains(capability))
            assertTrue(AidenRemoteCapability.PHONE_KNOWN.contains(capability))
            assertTrue(AidenRemoteCapability.REQUESTABLE.contains(capability))
        }

        val inboxEvents = section.getValue("inboxEvents").jsonArray.map {
            AidenSeamlessSyncWire.inboxHintEvent(it.toString().toByteArray())
        }
        assertEquals(
            listOf(
                AidenInboxHintEvent.Ready,
                AidenInboxHintEvent.Hint(listOf(AidenInboxHintDomain.CHATS, AidenInboxHintDomain.RUNS))
            ),
            inboxEvents
        )

        // All 8 hint domains round-trip through wireName / fromWire.
        val allDomainsJson = """{"protocolVersion":1,"type":"hint","domains":[${
            AidenInboxHintDomain.entries.joinToString(",") { "\"${it.wireName}\"" }
        }]}"""
        assertEquals(
            AidenInboxHintEvent.Hint(AidenInboxHintDomain.entries.toList()),
            AidenSeamlessSyncWire.inboxHintEvent(allDomainsJson.toByteArray())
        )

        val promptSection = section.getValue("currentRunPrompt").jsonObject
        val waiting = AidenSeamlessSyncWire.currentRunPrompt(promptSection.getValue("waiting").toString().toByteArray())
        assertEquals(1, waiting.protocolVersion)
        assertEquals("chat_fixture_01", waiting.chatId)
        assertEquals("run_fixture_01", waiting.runId)
        assertEquals("needs_approval", waiting.state)
        assertEquals(1, waiting.approvals.size)
        assertEquals("approval_fixture_01", waiting.approvals.single().approvalId)
        assertEquals("bash", waiting.approvals.single().toolName)
        assertEquals("Run npm test", waiting.approvals.single().summary)
        assertTrue(waiting.approvals.single().canAllow)
        assertEquals(listOf(AidenApprovalScope.ONCE), waiting.approvals.single().scopes)
        assertTrue(waiting.questions.isEmpty())

        val idle = AidenSeamlessSyncWire.currentRunPrompt(promptSection.getValue("idle").toString().toByteArray())
        assertEquals(
            AidenCurrentRunPrompt(
                protocolVersion = 1,
                chatId = "chat_fixture_01",
                runId = null,
                state = null,
                approvals = emptyList(),
                questions = emptyList()
            ),
            idle
        )

        // Strict inbox hint rejections.
        for (badInbox in listOf(
            """{"protocolVersion":2,"type":"ready"}""",
            """{"protocolVersion":1,"type":"ready","extra":true}""",
            """{"protocolVersion":1,"type":"hint","domains":[]}""",
            """{"protocolVersion":1,"type":"hint","domains":["unknown_domain"]}""",
            """{"protocolVersion":1,"type":"hint","domains":["chats","chats"]}""",
            """{"protocolVersion":1,"type":"hint","domains":["chats"],"extra":1}""",
            """{"protocolVersion":1,"type":"other"}"""
        )) {
            assertTrue(
                "expected refusal for $badInbox",
                runCatching { AidenSeamlessSyncWire.inboxHintEvent(badInbox.toByteArray()) }.exceptionOrNull() is AidenRemoteContractException
            )
        }

        // Strict current run prompt rejections.
        val waitingObj = promptSection.getValue("waiting").jsonObject
        val idleObj = promptSection.getValue("idle").jsonObject
        for (badPrompt in listOf(
            kotlinx.serialization.json.JsonObject(waitingObj + ("protocolVersion" to JsonPrimitive(2))),
            kotlinx.serialization.json.JsonObject(waitingObj + ("extra" to JsonPrimitive(true))),
            kotlinx.serialization.json.JsonObject(waitingObj - "runId"),
            kotlinx.serialization.json.JsonObject(waitingObj + ("runId" to JsonNull)),
            kotlinx.serialization.json.JsonObject(waitingObj + ("state" to JsonNull)),
            kotlinx.serialization.json.JsonObject(waitingObj + ("state" to JsonPrimitive("bogus"))),
            kotlinx.serialization.json.JsonObject(idleObj + ("approvals" to waitingObj.getValue("approvals")))
        )) {
            assertTrue(
                "expected refusal for $badPrompt",
                runCatching { AidenSeamlessSyncWire.currentRunPrompt(badPrompt) }.exceptionOrNull() is AidenRemoteContractException
            )
        }

        // Capabilities are negotiable via POST /device/capabilities.
        val grantedCaps = listOf(
            AidenRemoteCapability.SERVER_READ,
            AidenRemoteCapability.CHAT_READ,
            AidenRemoteCapability.INBOX_EVENTS,
            AidenRemoteCapability.RUNS_PROMPT_SNAPSHOT
        )
        server.enqueue(
            MockResponse()
                .setResponseCode(200)
                .setBody("""{"capabilities":${JsonArray(grantedCaps.map { JsonPrimitive(it.rawValue) })}}""")
        )
        val updated = client.updateDeviceCapabilities(
            listOf(AidenRemoteCapability.INBOX_EVENTS, AidenRemoteCapability.RUNS_PROMPT_SNAPSHOT)
        )
        assertEquals(grantedCaps, updated)
        val capRequest = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("POST", capRequest.method)
        assertEquals("/api/aiden/v1/device/capabilities", capRequest.path)
        assertEquals(
            listOf("inbox:events", "runs:prompt-snapshot"),
            Json.parseToJsonElement(capRequest.body.readUtf8()).jsonObject
                .getValue("accepts").jsonArray.map { it.jsonPrimitive.content }
        )
    }

    @Test
    fun currentRunPendingPromptCallsSnapshotRouteAndValidatesChatId() = runBlocking {
        val fixture = contractFixture()
        val promptSection = fixture.getValue("seamlessSync").jsonObject.getValue("currentRunPrompt").jsonObject
        val waitingBody = promptSection.getValue("waiting").toString()
        val idleBody = promptSection.getValue("idle").toString()

        server.enqueue(MockResponse().setResponseCode(200).setBody(waitingBody))
        val waiting = client.currentRunPendingPrompt("chat_fixture_01")
        assertEquals("run_fixture_01", waiting.runId)
        assertEquals("needs_approval", waiting.state)
        assertEquals("approval_fixture_01", waiting.approvals.single().approvalId)
        val req1 = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("GET", req1.method)
        assertEquals("/api/aiden/v1/chats/chat_fixture_01/runs/current/prompt", req1.path)
        assertEquals("1", req1.getHeader("Aiden-Protocol-Version"))

        server.enqueue(MockResponse().setResponseCode(200).setBody(idleBody))
        val idle = client.currentRunPendingPrompt("chat_fixture_01")
        assertNull(idle.runId)
        assertNull(idle.state)
        assertTrue(idle.approvals.isEmpty())
        assertTrue(idle.questions.isEmpty())
        val req2 = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("/api/aiden/v1/chats/chat_fixture_01/runs/current/prompt", req2.path)

        // Mismatched chatId in response body is refused.
        server.enqueue(MockResponse().setResponseCode(200).setBody(waitingBody))
        val mismatch = runCatching { client.currentRunPendingPrompt("chat_other_99") }.exceptionOrNull()
        assertTrue("expected contract mismatch refusal, got $mismatch", mismatch is AidenRemoteContractException.ProtocolViolation)
        server.takeRequest(5, TimeUnit.SECONDS)

        // Unsafe chatId is rejected locally without touching the network.
        val unsafe = runCatching { client.currentRunPendingPrompt("../escape") }.exceptionOrNull()
        assertNotNull(unsafe)
        assertNull(server.takeRequest(100, TimeUnit.MILLISECONDS))
    }

    @Test
    fun botSessionEventsSendsLastEventIdHeaderOnlyWithoutAfterQuery() = runBlocking {
        val fixture = contractFixture()
        val botId = fixture.getValue("botSession").jsonObject.getValue("botId").jsonPrimitive.content
        val eventJson = fixture.getValue("botSessionEvents").jsonArray.first().toString()
        val sseBody = "id: ep_fixture:1\nevent: snapshot\ndata: $eventJson\n\n"

        server.enqueue(
            MockResponse()
                .setResponseCode(200)
                .setHeader("Content-Type", "text/event-stream")
                .setBody(sseBody)
        )
        val resumed = client.botSessionEvents(botId, lastEventId = "ep_fixture:42").toList()
        assertEquals(1, resumed.size)
        val reqWithCursor = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("GET", reqWithCursor.method)
        assertEquals("/api/aiden/v1/bots/$botId/session/events", reqWithCursor.path)
        assertFalse(reqWithCursor.path!!.contains("after="))
        assertEquals("ep_fixture:42", reqWithCursor.getHeader("Last-Event-ID"))

        server.enqueue(
            MockResponse()
                .setResponseCode(200)
                .setHeader("Content-Type", "text/event-stream")
                .setBody(sseBody)
        )
        val fresh = client.botSessionEvents(botId).toList()
        assertEquals(1, fresh.size)
        val reqWithoutCursor = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("/api/aiden/v1/bots/$botId/session/events", reqWithoutCursor.path)
        assertNull(reqWithoutCursor.getHeader("Last-Event-ID"))
    }

    @Test
    fun workspaceLinkedFileUsesSingleByPathRequestOnRevision76Host(): Unit = runBlocking {
        val fileId = "file_" + "a".repeat(43)
        val version = "b".repeat(64)
        server.enqueue(
            MockResponse()
                .setResponseCode(200)
                .setBody(
                    """{"id":"$fileId","displayPath":"src/deep/nested/File.kt","content":"val answer = 42\n","version":"$version","truncated":false}"""
                )
        )

        val doc = client.workspaceLinkedFile("ws-1", "./src/deep/nested/File.kt")
        assertEquals(fileId, doc.id)
        assertEquals("src/deep/nested/File.kt", doc.displayPath)
        assertEquals("val answer = 42\n", doc.content)
        assertEquals(version, doc.version)
        assertFalse(doc.truncated)

        assertEquals(1, server.requestCount)
        val req = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("GET", req.method)
        assertEquals("/api/aiden/v1/workspaces/ws-1/files/by-path?path=src%2Fdeep%2Fnested%2FFile.kt", req.path)
    }

    @Test
    fun workspaceLinkedFileFallsBackToLegacyWalkOn404NotFoundAndCachesUnsupportedHost(): Unit = runBlocking {
        val dirId = "file_" + "d".repeat(43)
        val fileId = "file_" + "f".repeat(43)
        val version = "c".repeat(64)

        // First call: 404 not_found on by-path -> falls back to root page -> src page -> file read.
        server.enqueue(
            MockResponse()
                .setResponseCode(404)
                .setBody("""{"error":{"code":"not_found","message":"Not found","requestId":"req-404","retryable":false}}""")
        )
        server.enqueue(
            MockResponse()
                .setResponseCode(200)
                .setBody(
                    """{"snapshotId":"files_snap_root","entries":[{"id":"$dirId","displayPath":"src","name":"src","kind":"directory"}],"truncated":false,"maxEntries":4000,"maxDepth":20,"directoryPath":""}"""
                )
        )
        server.enqueue(
            MockResponse()
                .setResponseCode(200)
                .setBody(
                    """{"snapshotId":"files_snap_src","entries":[{"id":"$fileId","displayPath":"src/App.kt","name":"App.kt","kind":"file"}],"truncated":false,"maxEntries":4000,"maxDepth":20,"directoryPath":"src"}"""
                )
        )
        server.enqueue(
            MockResponse()
                .setResponseCode(200)
                .setBody(
                    """{"id":"$fileId","displayPath":"src/App.kt","content":"class App","version":"$version","truncated":false}"""
                )
        )

        val first = client.workspaceLinkedFile("ws-1", "./src/App.kt")
        assertEquals(fileId, first.id)
        assertEquals("src/App.kt", first.displayPath)
        assertEquals(4, server.requestCount)
        val firstPaths = (1..4).map { server.takeRequest(5, TimeUnit.SECONDS)!!.path!! }
        assertEquals("/api/aiden/v1/workspaces/ws-1/files/by-path?path=src%2FApp.kt", firstPaths[0])
        assertEquals("/api/aiden/v1/workspaces/ws-1/files?tree=1", firstPaths[1])
        assertEquals("/api/aiden/v1/workspaces/ws-1/files?tree=1&directory=$dirId", firstPaths[2])
        assertEquals("/api/aiden/v1/workspaces/ws-1/files/$fileId", firstPaths[3])

        // Second call in the same session skips by-path and goes directly to the legacy walk (3 requests).
        server.enqueue(
            MockResponse()
                .setResponseCode(200)
                .setBody(
                    """{"snapshotId":"files_snap_root2","entries":[{"id":"$dirId","displayPath":"src","name":"src","kind":"directory"}],"truncated":false,"maxEntries":4000,"maxDepth":20,"directoryPath":""}"""
                )
        )
        server.enqueue(
            MockResponse()
                .setResponseCode(200)
                .setBody(
                    """{"snapshotId":"files_snap_src2","entries":[{"id":"$fileId","displayPath":"src/App.kt","name":"App.kt","kind":"file"}],"truncated":false,"maxEntries":4000,"maxDepth":20,"directoryPath":"src"}"""
                )
        )
        server.enqueue(
            MockResponse()
                .setResponseCode(200)
                .setBody(
                    """{"id":"$fileId","displayPath":"src/App.kt","content":"class App","version":"$version","truncated":false}"""
                )
        )

        val second = client.workspaceLinkedFile("ws-1", "./src/App.kt")
        assertEquals(fileId, second.id)
        assertEquals(7, server.requestCount)
        val secondPaths = (1..3).map { server.takeRequest(5, TimeUnit.SECONDS)!!.path!! }
        assertTrue(secondPaths.none { it.contains("/files/by-path") })
        assertEquals("/api/aiden/v1/workspaces/ws-1/files?tree=1", secondPaths[0])
    }

    @Test
    fun workspaceLinkedFileDoesNotFallbackOn409WorkspaceUnavailableOrInvalidDocument(): Unit = runBlocking {
        server.enqueue(
            MockResponse()
                .setResponseCode(409)
                .setBody("""{"error":{"code":"workspace_unavailable","message":"File missing","requestId":"req-409","retryable":false}}""")
        )

        val error = runCatching {
            client.workspaceLinkedFile("ws-1", "./src/Missing.kt")
        }.exceptionOrNull()
        assertTrue("expected Server 409 error, got $error", error is AidenRemoteClientException.Server)
        val serverError = error as AidenRemoteClientException.Server
        assertEquals(409, serverError.statusCode)
        assertEquals(AidenRemoteErrorCode.WORKSPACE_UNAVAILABLE, serverError.body.code)
        assertEquals(1, server.requestCount)
        server.takeRequest(5, TimeUnit.SECONDS)

        // Mismatched displayPath in 200 response fails validation without fallback.
        val fileId = "file_" + "a".repeat(43)
        val version = "b".repeat(64)
        server.enqueue(
            MockResponse()
                .setResponseCode(200)
                .setBody(
                    """{"id":"$fileId","displayPath":"src/Other.kt","content":"wrong","version":"$version","truncated":false}"""
                )
        )
        val mismatch = runCatching {
            client.workspaceLinkedFile("ws-1", "./src/Expected.kt")
        }.exceptionOrNull()
        assertTrue("expected InvalidResponse, got $mismatch", mismatch is AidenRemoteClientException.InvalidResponse)
        assertEquals(2, server.requestCount)
        server.takeRequest(5, TimeUnit.SECONDS)
        Unit
    }

    @Test
    fun scheduledTaskValidatesIdentifierAndResponseId(): Unit = runBlocking {
        val rawFixture = contractFixture().getValue("scheduledTask").jsonObject
        val rev = "rev_" + "r".repeat(43)
        val rawTaskJson = kotlinx.serialization.json.JsonObject(rawFixture + ("revision" to JsonPrimitive(rev))).toString()

        // Unsafe / traversal / empty IDs are rejected locally before touching the network.
        for (badId in listOf("", ".", "..", "task/../../bad", "task id", "a".repeat(161))) {
            val failure = runCatching { client.scheduledTask(badId) }.exceptionOrNull()
            assertTrue("expected InvalidResponse for '$badId', got $failure", failure is AidenRemoteClientException.InvalidResponse)
        }
        assertEquals(0, server.requestCount)

        // Mismatched id in response is refused.
        server.enqueue(MockResponse().setResponseCode(200).setBody(rawTaskJson))
        val mismatch = runCatching { client.scheduledTask("task_other_01") }.exceptionOrNull()
        assertTrue("expected InvalidResponse on mismatched task id, got $mismatch", mismatch is AidenRemoteClientException.InvalidResponse)
        assertEquals("/api/aiden/v1/scheduled-tasks/task_other_01", server.takeRequest(5, TimeUnit.SECONDS)!!.path)

        // Matching id succeeds.
        server.enqueue(MockResponse().setResponseCode(200).setBody(rawTaskJson))
        val task = client.scheduledTask("task_fixture_01")
        assertEquals("task_fixture_01", task.id)
        assertEquals("/api/aiden/v1/scheduled-tasks/task_fixture_01", server.takeRequest(5, TimeUnit.SECONDS)!!.path)
        Unit
    }

    @Test
    fun inboxEventsBoundsSingleLineWithoutNewlineTo160KiB(): Unit = runBlocking {
        // A faulty host sending >160 KiB with no newline must fail with FrameTooLarge instead of buffering unboundedly.
        server.enqueue(
            MockResponse()
                .setResponseCode(200)
                .setHeader("Content-Type", "text/event-stream")
                .setBody("x".repeat(200 * 1_024))
        )
        val oversized = runCatching {
            withTimeout(5_000) { client.inboxEvents().toList() }
        }.exceptionOrNull()
        assertTrue(
            "expected FrameTooLarge for unbounded SSE line, got $oversized",
            oversized is AidenSSEParserException.FrameTooLarge
        )
        server.takeRequest(5, TimeUnit.SECONDS)!!

        // Valid CRLF-delimited ready and hint frames still parse cleanly through the bounded line reader.
        server.enqueue(
            MockResponse()
                .setResponseCode(200)
                .setHeader("Content-Type", "text/event-stream")
                .setBody(
                    "event: ready\r\ndata: {\"protocolVersion\":1,\"type\":\"ready\"}\r\n\r\n" +
                        "event: hint\r\ndata: {\"protocolVersion\":1,\"type\":\"hint\",\"domains\":[\"chats\"]}\r\n\r\n"
                )
        )
        val parsed = withTimeout(5_000) { client.inboxEvents().toList() }
        assertEquals(
            listOf(
                AidenInboxHintEvent.Ready,
                AidenInboxHintEvent.Hint(listOf(AidenInboxHintDomain.CHATS))
            ),
            parsed
        )
        server.takeRequest(5, TimeUnit.SECONDS)!!
        Unit
    }
}
