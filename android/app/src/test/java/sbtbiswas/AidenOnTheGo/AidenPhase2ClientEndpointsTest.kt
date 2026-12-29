package sbtbiswas.AidenOnTheGo

import java.time.Instant
import java.util.Base64
import java.util.UUID
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collect
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.yield
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.decodeFromJsonElement
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import okhttp3.OkHttpClient
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Before
import org.junit.Test
import sbtbiswas.AidenOnTheGo.models.AidenAttachmentKind
import sbtbiswas.AidenOnTheGo.models.AidenAttachmentUpload
import sbtbiswas.AidenOnTheGo.models.AidenAttachmentUploadSerializer
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionSendRequest
import sbtbiswas.AidenOnTheGo.models.AidenBotWireJson
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTaskMode
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTaskMutation
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTaskPermission
import sbtbiswas.AidenOnTheGo.models.AidenServer
import sbtbiswas.AidenOnTheGo.models.AidenTurnRequestBuilder
import sbtbiswas.AidenOnTheGo.models.AidenTurnStart
import sbtbiswas.AidenOnTheGo.features.remote.aidenProgressCapabilitiesToRequest
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.protocol.AidenInboxHintDomain
import sbtbiswas.AidenOnTheGo.protocol.AidenInboxHintEvent
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteContractException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorCode
import sbtbiswas.AidenOnTheGo.protocol.AidenSSEParserException

class AidenPhase2ClientEndpointsTest {
    private lateinit var server: MockWebServer
    private lateinit var client: AidenRemoteClient
    private lateinit var httpClient: OkHttpClient

    private val wire = Json { ignoreUnknownKeys = true; encodeDefaults = true; explicitNulls = false }
    private val strictWire = Json { ignoreUnknownKeys = false; encodeDefaults = true; explicitNulls = false }

    private val contract: JsonObject by lazy {
        val text = requireNotNull(javaClass.classLoader?.getResourceAsStream("contract.json")) { "contract.json" }
            .bufferedReader().use { it.readText() }
        Json.parseToJsonElement(text).jsonObject
    }

    @Before
    fun setup() {
        server = MockWebServer()
        server.start()
        httpClient = OkHttpClient.Builder().build()
        client = AidenRemoteClient(
            endpoint = server.url("/api/aiden/v1").toString().trimEnd('/'),
            credential = "test_credential_123",
            customOkHttpClient = httpClient
        )
    }

    @After
    fun teardown() {
        server.shutdown()
    }

    private fun jsonResponse(body: Any, status: Int = 200): MockResponse =
        MockResponse()
            .setResponseCode(status)
            .setHeader("Content-Type", "application/json")
            .setBody(body.toString())

    private fun errorResponse(status: Int, code: String, message: String = "Refused."): MockResponse =
        jsonResponse(
            """{"error":{"code":"$code","message":"$message","requestId":"req_test","retryable":false}}""",
            status
        )

    private fun sse(body: String): MockResponse =
        MockResponse()
            .setResponseCode(200)
            .setHeader("Content-Type", "text/event-stream")
            .setBody(body)

    private suspend fun expectFailure(block: suspend () -> Unit): Throwable {
        var failure: Throwable? = null
        try {
            block()
        } catch (error: Throwable) {
            failure = error
        }
        if (failure == null) fail("Expected the call to fail")
        return failure!!
    }

    private fun bodyObject(request: okhttp3.mockwebserver.RecordedRequest): JsonObject =
        Json.parseToJsonElement(request.body.readUtf8()).jsonObject

    @Test
    fun inboxEventsStreamsReadyAndHintFramesWithExactHeadersAndStrictValidation() = runBlocking {
        val body = "event: ready\ndata: {\"protocolVersion\":1,\"type\":\"ready\"}\n\n" +
            ": heartbeat\n\n" +
            "event: hint\ndata: {\"protocolVersion\":1,\"type\":\"hint\",\"domains\":[\"chats\",\"runs\"]}\n\n"
        server.enqueue(sse(body))

        val events = client.inboxEvents().toList()
        assertEquals(
            listOf(
                AidenInboxHintEvent.Ready,
                AidenInboxHintEvent.Hint(listOf(AidenInboxHintDomain.CHATS, AidenInboxHintDomain.RUNS))
            ),
            events
        )
        val request = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("GET", request.method)
        assertEquals("/api/aiden/v1/inbox/events", request.path)
        assertNull(request.requestUrl!!.query)
        assertEquals("text/event-stream", request.getHeader("Accept"))
        assertEquals("Bearer test_credential_123", request.getHeader("Authorization"))
        assertEquals("1", request.getHeader("Aiden-Protocol-Version"))
        assertNull(request.getHeader("Last-Event-ID"))

        // A frame name must match its JSON type, unknown fields are refused, and missing data fails.
        for ((label, malformed) in listOf(
            "event name mismatch" to "event: hint\ndata: {\"protocolVersion\":1,\"type\":\"ready\"}\n\n",
            "unknown field" to "event: ready\ndata: {\"protocolVersion\":1,\"type\":\"ready\",\"extra\":true}\n\n",
            "missing data" to "event: ready\n\n",
            "unknown domain" to "data: {\"protocolVersion\":1,\"type\":\"hint\",\"domains\":[\"elsewhere\"]}\n\n"
        )) {
            server.enqueue(sse(malformed))
            val failure = expectFailure { client.inboxEvents().toList() }
            assertNotNull("$label should fail", failure)
            server.takeRequest(5, TimeUnit.SECONDS)!!
        }

        // EOF is not a delimiter: a truncated frame is discarded, not applied.
        server.enqueue(sse("event: ready\ndata: {\"protocolVersion\":1,\"type\":\"ready\"}"))
        assertTrue(client.inboxEvents().toList().isEmpty())
        server.takeRequest(5, TimeUnit.SECONDS)!!
        Unit
    }

    @Test
    fun inboxEventsCancellationClosesTheSocket() = runBlocking {
        server.enqueue(
            sse(": keep-alive\n".repeat(2_000))
                .throttleBody(1, 100, TimeUnit.MILLISECONDS)
        )
        val collector = launch { client.inboxEvents().collect() }
        yield()
        withTimeout(5_000) {
            while (server.requestCount == 0) delay(10)
        }
        val request = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("/api/aiden/v1/inbox/events", request.path)
        collector.cancelAndJoin()

        repeat(40) {
            if (httpClient.dispatcher.runningCallsCount() == 0) return@repeat
            delay(25)
        }
        assertEquals(0, httpClient.dispatcher.runningCallsCount())
    }

    @Test
    fun scheduledCreateUpdateAndPreviewMatchTheWireContract() = runBlocking {
        val rawFixture = contract.getValue("scheduledTask").jsonObject
        val rev = "rev_" + "r".repeat(43)
        val fixture = JsonObject(rawFixture + ("revision" to JsonPrimitive(rev)))
        val mutation = AidenScheduledTaskMutation(
            name = "Daily",
            schedule = "0 8 * * *",
            timezone = "UTC",
            mode = AidenScheduledTaskMode.LLM,
            permission = AidenScheduledTaskPermission.READ_ONLY,
            providerId = "provider-1",
            modelId = "model-1",
            prompt = "Summarize",
            notify = true
        )
        val key = UUID.fromString("11111111-1111-1111-1111-111111111111")
        val expectedBody = Json.parseToJsonElement(
            """{"name":"Daily","schedule":"0 8 * * *","timezone":"UTC","mode":"llm","permission":"read-only","providerId":"provider-1","modelId":"model-1","prompt":"Summarize","notify":true,"confirmedForeground":true}"""
        )

        server.enqueue(jsonResponse(fixture, 201))
        val created = client.createScheduledTask(mutation, key)
        assertEquals("task_fixture_01", created.id)
        val createRequest = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("POST", createRequest.method)
        assertEquals("/api/aiden/v1/scheduled-tasks", createRequest.path)
        assertEquals(key.toString().lowercase(), createRequest.getHeader("Idempotency-Key"))
        assertEquals(expectedBody, bodyObject(createRequest))

        server.enqueue(jsonResponse(fixture, 200))
        val updated = client.updateScheduledTask("task_fixture_01", rev, mutation)
        assertEquals("task_fixture_01", updated.id)
        val updateRequest = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("PATCH", updateRequest.method)
        assertEquals("/api/aiden/v1/scheduled-tasks/task_fixture_01", updateRequest.path)
        assertEquals(rev, updateRequest.getHeader("If-Match"))
        assertNull(updateRequest.getHeader("Idempotency-Key"))
        assertEquals(expectedBody, bodyObject(updateRequest))

        server.enqueue(
            jsonResponse(
                """{"dates":["2026-12-29T14:00:00.000Z","2026-12-30T14:00:00.000Z"]}"""
            )
        )
        val dates = client.previewSchedule("0 9 * * *", "America/New_York", count = 99)
        assertEquals(
            listOf(Instant.parse("2026-12-29T14:00:00Z"), Instant.parse("2026-12-30T14:00:00Z")),
            dates
        )
        val previewRequest = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("POST", previewRequest.method)
        assertEquals("/api/aiden/v1/scheduled-tasks/preview", previewRequest.path)
        assertEquals(
            Json.parseToJsonElement("""{"cron":"0 9 * * *","timezone":"America/New_York","count":20}"""),
            bodyObject(previewRequest)
        )
        assertNull(previewRequest.getHeader("Idempotency-Key"))

        // Strict decoders reject unknown fields in task and preview replies.
        server.enqueue(jsonResponse(JsonObject(fixture + ("extra" to JsonPrimitive(true))), 201))
        assertTrue(
            expectFailure { client.createScheduledTask(mutation, key) } is AidenRemoteClientException.InvalidResponse
        )
        server.takeRequest(5, TimeUnit.SECONDS)!!

        server.enqueue(jsonResponse("""{"dates":[],"extra":true}"""))
        assertTrue(
            expectFailure { client.previewSchedule("0 9 * * *", "UTC") } is AidenRemoteClientException.InvalidResponse
        )
        server.takeRequest(5, TimeUnit.SECONDS)!!

        val tooManyDates = (0..20).joinToString(",") { "\"2026-12-30T14:00:00.000Z\"" }
        server.enqueue(jsonResponse("""{"dates":[$tooManyDates]}"""))
        assertTrue(
            expectFailure { client.previewSchedule("0 9 * * *", "UTC") } is AidenRemoteClientException.InvalidResponse
        )
        server.takeRequest(5, TimeUnit.SECONDS)!!
        Unit
    }

    @Test
    fun scheduledTaskDecodingRunsTaskValidationAndChecksIdentifiers() = runBlocking {
        val rawFixture = contract.getValue("scheduledTask").jsonObject
        val validRevision = "rev_" + "r".repeat(43)
        val fixture = JsonObject(rawFixture + ("revision" to JsonPrimitive(validRevision)))
        val mutation = AidenScheduledTaskMutation(
            name = "Daily",
            schedule = "0 8 * * *",
            timezone = "UTC",
            mode = AidenScheduledTaskMode.LLM,
            permission = AidenScheduledTaskPermission.READ_ONLY,
            prompt = "Summarize",
            notify = true
        )
        val key = UUID.fromString("22222222-2222-2222-2222-222222222222")

        // Create validates the returned task inside decodeScheduledTask.
        server.enqueue(jsonResponse(JsonObject(fixture + ("id" to JsonPrimitive("task/../../bad"))), 201))
        assertTrue(
            expectFailure { client.createScheduledTask(mutation, key) } is AidenRemoteClientException.InvalidResponse
        )
        server.takeRequest(5, TimeUnit.SECONDS)!!

        server.enqueue(jsonResponse(JsonObject(fixture + ("revision" to JsonPrimitive("task_revision_2"))), 201))
        assertTrue(
            expectFailure { client.createScheduledTask(mutation, key) } is AidenRemoteClientException.InvalidResponse
        )
        server.takeRequest(5, TimeUnit.SECONDS)!!

        server.enqueue(
            jsonResponse(
                JsonObject(
                    fixture + (
                        "mcpServerIds" to JsonArray(listOf(JsonPrimitive("mcp-1"), JsonPrimitive("mcp-1")))
                    )
                ),
                200
            )
        )
        assertTrue(
            expectFailure { client.updateScheduledTask("task_fixture_01", validRevision, mutation) } is AidenRemoteClientException.InvalidResponse
        )
        server.takeRequest(5, TimeUnit.SECONDS)!!

        // Update accepts only an id matching the task grammar and a valid revision header.
        val requestsBeforeValidation = server.requestCount
        assertTrue(
            expectFailure { client.updateScheduledTask("task/../../bad", validRevision, mutation) } is AidenRemoteClientException.InvalidResponse
        )
        assertTrue(
            expectFailure { client.updateScheduledTask("task_fixture_01", "bad revision", mutation) } is AidenRemoteClientException.InvalidResponse
        )
        assertEquals(requestsBeforeValidation, server.requestCount)

        server.enqueue(jsonResponse(fixture, 200))
        assertTrue(
            expectFailure { client.updateScheduledTask("task_other_01", validRevision, mutation) } is AidenRemoteClientException.InvalidResponse
        )
        server.takeRequest(5, TimeUnit.SECONDS)!!

        // The same response succeeds when the id matches.
        server.enqueue(jsonResponse(fixture, 200))
        assertEquals("task_fixture_01", client.updateScheduledTask("task_fixture_01", validRevision, mutation).id)
        val accepted = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals(validRevision, accepted.getHeader("If-Match"))
        Unit
    }

    @Test
    fun scheduledScriptsAndMcpServersMatchStrictWireBounds() = runBlocking {
        val scriptId = "script_" + "a".repeat(43)
        server.enqueue(jsonResponse("""{"scripts":[{"id":"$scriptId","name":"daily.sh"}]}"""))
        val scripts = client.scheduledScripts("workspace-1")
        assertEquals(listOf(scriptId to "daily.sh"), scripts.map { it.id to it.name })
        val scriptsRequest = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("GET", scriptsRequest.method)
        assertEquals("/api/aiden/v1/scheduled-tasks/scripts?workspaceId=workspace-1", scriptsRequest.path)

        server.enqueue(jsonResponse("""{"scripts":[]}"""))
        assertTrue(client.scheduledScripts().isEmpty())
        val scriptsWithoutWorkspace = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("/api/aiden/v1/scheduled-tasks/scripts", scriptsWithoutWorkspace.path)

        // Unknown fields, duplicate keys, and iOS bound violations are rejected.
        server.enqueue(jsonResponse("""{"scripts":[{"id":"$scriptId","name":"daily.sh","path":"/tmp/daily.sh"}]}"""))
        assertTrue(expectFailure { client.scheduledScripts() } is AidenRemoteClientException.InvalidResponse)
        server.takeRequest(5, TimeUnit.SECONDS)!!

        server.enqueue(jsonResponse("""{"scripts":[],"scripts":[]}"""))
        assertTrue(expectFailure { client.scheduledScripts() } is AidenRemoteContractException.DuplicateJsonKey)
        server.takeRequest(5, TimeUnit.SECONDS)!!

        server.enqueue(jsonResponse("""{"scripts":[{"id":"script_short","name":"daily.sh"}]}"""))
        assertTrue(expectFailure { client.scheduledScripts() } is AidenRemoteClientException.InvalidResponse)
        server.takeRequest(5, TimeUnit.SECONDS)!!

        server.enqueue(jsonResponse("""{"scripts":[{"id":"$scriptId","name":""}]}"""))
        assertTrue(expectFailure { client.scheduledScripts() } is AidenRemoteClientException.InvalidResponse)
        server.takeRequest(5, TimeUnit.SECONDS)!!

        val tooManyScripts = (0..4_000).joinToString(",") { """{"id":"$scriptId","name":"daily.sh"}""" }
        server.enqueue(jsonResponse("""{"scripts":[$tooManyScripts]}"""))
        assertTrue(expectFailure { client.scheduledScripts() } is AidenRemoteClientException.InvalidResponse)
        server.takeRequest(5, TimeUnit.SECONDS)!!

        server.enqueue(jsonResponse("""{"servers":[{"id":"mcp-1","name":"GitHub"},{"id":"mcp-2","name":"Linear"}]}"""))
        val servers = client.scheduledMcpServers()
        assertEquals(listOf("mcp-1", "mcp-2"), servers.map { it.id })
        val serversRequest = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("GET", serversRequest.method)
        assertEquals("/api/aiden/v1/scheduled-tasks/mcp-servers", serversRequest.path)

        server.enqueue(jsonResponse("""{"servers":[{"id":"mcp-1","name":"GitHub"},{"id":"mcp-1","name":"Duplicate"}]}"""))
        assertTrue(expectFailure { client.scheduledMcpServers() } is AidenRemoteClientException.InvalidResponse)
        server.takeRequest(5, TimeUnit.SECONDS)!!

        val longName = "n".repeat(257)
        server.enqueue(jsonResponse("""{"servers":[{"id":"mcp-1","name":"$longName"}]}"""))
        assertTrue(expectFailure { client.scheduledMcpServers() } is AidenRemoteClientException.InvalidResponse)
        server.takeRequest(5, TimeUnit.SECONDS)!!

        server.enqueue(jsonResponse("""{"servers":[{"id":"","name":"GitHub"}]}"""))
        assertTrue(expectFailure { client.scheduledMcpServers() } is AidenRemoteClientException.InvalidResponse)
        server.takeRequest(5, TimeUnit.SECONDS)!!

        server.enqueue(jsonResponse("""{"servers":[{"id":"mcp-1","name":"GitHub","extra":true}]}"""))
        assertTrue(expectFailure { client.scheduledMcpServers() } is AidenRemoteClientException.InvalidResponse)
        server.takeRequest(5, TimeUnit.SECONDS)!!

        server.enqueue(jsonResponse("""{"servers":[],"servers":[]}"""))
        assertTrue(expectFailure { client.scheduledMcpServers() } is AidenRemoteContractException.DuplicateJsonKey)
        server.takeRequest(5, TimeUnit.SECONDS)!!

        val tooManyServers = (0..4_000).joinToString(",") { """{"id":"mcp-$it","name":"Server $it"}""" }
        server.enqueue(jsonResponse("""{"servers":[$tooManyServers]}"""))
        assertTrue(expectFailure { client.scheduledMcpServers() } is AidenRemoteClientException.InvalidResponse)
        server.takeRequest(5, TimeUnit.SECONDS)!!
        Unit
    }

    @Test
    fun chatRenamePatchesTitleWithRevisionAndStrictResponse() = runBlocking {
        val chat = contract.getValue("chat").jsonObject
        val chatId = chat.getValue("id").jsonPrimitive.content
        val revision = chat.getValue("revision").jsonPrimitive.content

        server.enqueue(jsonResponse(chat))
        val renamed = client.updateChat(chatId, revision, "Renamed")
        assertEquals(chatId, renamed.id)
        val patch = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("PATCH", patch.method)
        assertEquals("/api/aiden/v1/chats/$chatId", patch.path)
        assertEquals(revision, patch.getHeader("If-Match"))
        assertEquals(Json.parseToJsonElement("""{"title":"Renamed"}"""), bodyObject(patch))

        // A response for another chat id and an unknown field are both refused.
        server.enqueue(jsonResponse(chat))
        assertTrue(
            expectFailure { client.updateChat("chat_other_01", revision, "Renamed") }
                is AidenRemoteClientException.InvalidResponse
        )
        server.takeRequest(5, TimeUnit.SECONDS)!!

        server.enqueue(jsonResponse(JsonObject(chat + ("extra" to JsonPrimitive(true)))))
        assertTrue(
            expectFailure { client.updateChat(chatId, revision, "Renamed") }
                is AidenRemoteClientException.InvalidResponse
        )
        server.takeRequest(5, TimeUnit.SECONDS)!!
        Unit
    }

    @Test
    fun gitComparisonDiffPostsComparisonAndFileAndValidatesTheGitResult() = runBlocking {
        val fileId = "file_" + "G".repeat(43)
        val body = """
            {
              "operationId": "op_comparison_diff_01",
              "status": "snapshot",
              "snapshotId": "cmp_demo_01",
              "capability": {"allowed": true},
              "result": {
                "kind": "diff",
                "displayPath": "README.md",
                "truncated": false,
                "diff": "@@ -1 +1 @@\n-old\n+new"
              }
            }
        """.trimIndent()
        server.enqueue(jsonResponse(body))
        val result = client.gitComparisonDiff("ws-1", "cmp_demo_01", fileId)
        assertEquals("op_comparison_diff_01", result.operationId)
        assertEquals("README.md", result.diff?.displayPath)
        val request = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("POST", request.method)
        assertEquals("/api/aiden/v1/workspaces/ws-1/git/comparison-diff", request.path)
        assertEquals(
            Json.parseToJsonElement("""{"comparisonId":"cmp_demo_01","fileId":"$fileId"}"""),
            bodyObject(request)
        )

        server.enqueue(
            jsonResponse(
                """
                {"operationId":"op_comparison_diff_02","status":"snapshot","snapshotId":"cmp_demo_01",
                 "result":{"kind":"diff","displayPath":"../escape","truncated":false,"diff":"x"}}
                """.trimIndent()
            )
        )
        assertTrue(
            expectFailure { client.gitComparisonDiff("ws-1", "cmp_demo_01", fileId) }
                is AidenRemoteClientException.InvalidResponse
        )
        server.takeRequest(5, TimeUnit.SECONDS)!!

        server.enqueue(
            jsonResponse(
                """
                {"operationId":"op_comparison_diff_03","status":"snapshot","snapshotId":"cmp_demo_01",
                 "result":{"kind":"diff","displayPath":"README.md","truncated":false,"diff":"x","extra":true}}
                """.trimIndent()
            )
        )
        assertTrue(
            expectFailure { client.gitComparisonDiff("ws-1", "cmp_demo_01", fileId) }
                is AidenRemoteClientException.InvalidResponse
        )
        server.takeRequest(5, TimeUnit.SECONDS)!!
        Unit
    }

    @Test
    fun botAttachmentUploadRemoveAndContentMatchTheBotRoutes() = runBlocking {
        val attachments = contract.getValue("botAttachments").jsonObject
        val imageRequest = attachments.getValue("imageUpload").jsonObject.getValue("request").jsonObject
        val imageResponse = attachments.getValue("imageUpload").jsonObject.getValue("response").jsonObject
        val upload = AidenAttachmentUpload.Image(
            name = imageRequest.getValue("name").jsonPrimitive.content,
            mimeType = imageRequest.getValue("mimeType").jsonPrimitive.content,
            data = imageRequest.getValue("data").jsonPrimitive.content
        )
        // The upload envelope has only the four chat-attachment fields (no polymorphic discriminator).
        assertEquals(imageRequest, strictWire.encodeToJsonElement(AidenAttachmentUploadSerializer, upload))

        server.enqueue(jsonResponse(imageResponse, 201))
        val reference = client.uploadBotAttachment("bot_fixture_01", upload)
        assertEquals("att_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", reference.id)
        assertEquals(AidenAttachmentKind.IMAGE, reference.kind)
        val uploadReq = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("POST", uploadReq.method)
        assertEquals("/api/aiden/v1/bots/bot_fixture_01/attachments", uploadReq.path)
        assertTrue(uploadReq.getHeader("Content-Type")!!.startsWith("application/json"))
        assertEquals(imageRequest, bodyObject(uploadReq))

        // Raw picture bytes use the same raw route envelope as chat uploads.
        val raw = contract.getValue("rawUploads").jsonObject
        val rawRequest = raw.getValue("request").jsonObject
        val rawBytes = Base64.getDecoder().decode(rawRequest.getValue("bodyBase64").jsonPrimitive.content)
        val rawUpload = AidenAttachmentUpload.Image(
            name = rawRequest.getValue("name").jsonPrimitive.content,
            mimeType = rawRequest.getValue("contentType").jsonPrimitive.content,
            data = rawRequest.getValue("bodyBase64").jsonPrimitive.content
        )
        server.enqueue(jsonResponse(raw.getValue("response").jsonObject, 201))
        client.uploadBotAttachment("bot_fixture_01", rawUpload, rawImages = true)
        val rawReq = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("POST", rawReq.method)
        assertEquals("/api/aiden/v1/bots/bot_fixture_01/attachments", rawReq.path)
        assertEquals(rawRequest.getValue("contentType").jsonPrimitive.content, rawReq.getHeader("Content-Type"))
        assertEquals(rawRequest.getValue("encodedName").jsonPrimitive.content, rawReq.getHeader("Aiden-Attachment-Name"))
        assertEquals(Base64.getEncoder().encodeToString(rawBytes), Base64.getEncoder().encodeToString(rawReq.body.readByteArray()))

        // Unknown response fields fail closed.
        server.enqueue(jsonResponse(JsonObject(imageResponse + ("extra" to JsonPrimitive(true))), 201))
        assertTrue(
            expectFailure { client.uploadBotAttachment("bot_fixture_01", upload) }
                is AidenRemoteClientException.InvalidResponse
        )
        server.takeRequest(5, TimeUnit.SECONDS)!!

        server.enqueue(MockResponse().setResponseCode(204))
        client.removeBotAttachment("bot_fixture_01", reference.id)
        val removeReq = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("DELETE", removeReq.method)
        assertEquals("/api/aiden/v1/bots/bot_fixture_01/attachments/${reference.id}", removeReq.path)

        server.enqueue(
            MockResponse()
                .setResponseCode(200)
                .setHeader("Content-Type", "image/png")
                .setBody("png-bytes")
        )
        val content = client.botAttachmentContent("chat_bot_01", reference.id)
        assertEquals("png-bytes", String(content.data))
        val contentReq = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("GET", contentReq.method)
        assertEquals("/api/aiden/v1/chats/chat_bot_01/attachments/${reference.id}/content", contentReq.path)
        assertEquals("image/jpeg, image/png", contentReq.getHeader("Accept"))
    }

    @Test
    fun writeBotConversationFilePutsContentAndValidatesTheReturnedDocument() = runBlocking {
        val fileId = "file_" + "F".repeat(43)
        val document = """
            {"id":"$fileId","displayPath":"notes.md","content":"Saved","version":"file_revision_2","truncated":false}
        """.trimIndent()
        server.enqueue(jsonResponse(document))
        val saved = client.writeBotConversationFile(
            chatId = "chat_bot_01",
            fileId = fileId,
            content = "Saved",
            expectedVersion = "file_revision_1"
        )
        assertEquals(fileId, saved.id)
        assertEquals("notes.md", saved.displayPath)
        assertEquals("file_revision_2", saved.version)
        val put = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("PUT", put.method)
        assertEquals("/api/aiden/v1/bot-conversations/chat_bot_01/files/$fileId", put.path)
        assertEquals(
            Json.parseToJsonElement("""{"content":"Saved","expectedVersion":"file_revision_1"}"""),
            bodyObject(put)
        )

        // A mismatched returned id and an unknown field are refused.
        server.enqueue(
            jsonResponse(
                """{"id":"file_${"X".repeat(43)}","displayPath":"notes.md","content":"Saved","version":"file_revision_2","truncated":false}"""
            )
        )
        assertTrue(
            expectFailure { client.writeBotConversationFile("chat_bot_01", fileId, "Saved", "file_revision_1") }
                is AidenRemoteClientException.InvalidResponse
        )
        server.takeRequest(5, TimeUnit.SECONDS)!!

        server.enqueue(jsonResponse(JsonObject(Json.parseToJsonElement(document).jsonObject + ("extra" to JsonPrimitive(true)))))
        assertTrue(
            expectFailure { client.writeBotConversationFile("chat_bot_01", fileId, "Saved", "file_revision_1") }
                is AidenRemoteClientException.InvalidResponse
        )
        server.takeRequest(5, TimeUnit.SECONDS)!!
        Unit
    }

    @Test
    fun sendBotMessageCarriesAttachmentIdsAndRefusesInvalidShapes() = runBlocking {
        val attachments = contract.getValue("botAttachments").jsonObject
        val send = attachments.getValue("send").jsonObject
        val sendRequest = send.getValue("request").jsonObject
        val ids = sendRequest.getValue("attachmentIds").jsonArray.map { it.jsonPrimitive.content }
        val sendResponse = send.getValue("response").toString()
        val key = UUID.fromString("22222222-2222-2222-2222-222222222222")

        server.enqueue(jsonResponse(sendResponse, 202))
        val receipt = client.sendBotMessage(
            botId = "bot_fixture_01",
            text = sendRequest.getValue("text").jsonPrimitive.content,
            idempotencyKey = key,
            attachmentIds = ids
        )
        assertEquals("18", receipt.submissionId)
        val sendHttp = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("POST", sendHttp.method)
        assertEquals("/api/aiden/v1/bots/bot_fixture_01/messages", sendHttp.path)
        assertEquals(key.toString().lowercase(), sendHttp.getHeader("Idempotency-Key"))
        assertEquals(sendRequest, bodyObject(sendHttp))

        val only = attachments.getValue("attachmentsOnly").jsonObject
        val onlyIds = only.getValue("attachmentIds").jsonArray.map { it.jsonPrimitive.content }
        server.enqueue(jsonResponse(sendResponse, 202))
        client.sendBotMessage("bot_fixture_01", only.getValue("text").jsonPrimitive.content, UUID.randomUUID(), attachmentIds = onlyIds)
        val onlyHttp = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals(only, bodyObject(onlyHttp))

        // An empty local list means no attachments, so the body stays the revision-29 shape.
        server.enqueue(jsonResponse("""{"submissionId":"19","deduped":false,"state":"running","interrupted":false}""", 202))
        client.sendBotMessage("bot_fixture_01", "Hi", UUID.randomUUID(), attachmentIds = emptyList())
        val plainHttp = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals(Json.parseToJsonElement("""{"text":"Hi"}"""), bodyObject(plainHttp))

        // The fixture's rejected sends never decode as requests.
        val botJson = AidenBotWireJson.json
        for (rejected in attachments.getValue("rejectedSends").jsonArray) {
            assertTrue(
                "Expected $rejected to be refused",
                runCatching {
                    botJson.decodeFromJsonElement(AidenBotSessionSendRequest.serializer(), rejected)
                }.isFailure
            )
        }
        // Empty attachmentIds on the wire is refused, not read as no attachments.
        assertTrue(
            runCatching {
                botJson.decodeFromJsonElement(
                    AidenBotSessionSendRequest.serializer(),
                    Json.parseToJsonElement("""{"text":"Hi","attachmentIds":[]}""")
                )
            }.isFailure
        )
        // A direct client call with invalid attachment ids is refused before the network.
        val requestsBefore = server.requestCount
        assertTrue(
            expectFailure {
                client.sendBotMessage("bot_fixture_01", "Hi", UUID.randomUUID(), attachmentIds = listOf("att_short"))
            } is sbtbiswas.AidenOnTheGo.protocol.AidenBotContractException
        )
        assertEquals(requestsBefore, server.requestCount)
    }

    @Test
    fun agentSliderSaveSelectionEncodesOnlyForValidSelections() {
        val fixture = contract.getValue("agentSlider").jsonObject.getValue("turnRequest")
        val decoded = wire.decodeFromJsonElement(AidenTurnStart.serializer(), fixture)
        assertEquals(true, decoded.saveSelection)
        assertEquals(fixture, wire.encodeToJsonElement(AidenTurnStart.serializer(), decoded))

        val noSelection = AidenTurnRequestBuilder.make(
            text = "Hi",
            providerId = null,
            modelId = null,
            thinkingLevel = null,
            attachments = emptyList(),
            saveSelection = true
        )
        assertEquals(
            Json.parseToJsonElement("""{"text":"Hi"}"""),
            wire.encodeToJsonElement(AidenTurnStart.serializer(), noSelection)
        )

        val saved = AidenTurnRequestBuilder.make(
            text = "Think harder about this.",
            providerId = "provider_fixture",
            modelId = "model_fixture",
            thinkingLevel = "high",
            attachments = emptyList(),
            saveSelection = true
        )
        assertEquals(true, saved.saveSelection)
        assertEquals(
            fixture,
            wire.encodeToJsonElement(AidenTurnStart.serializer(), saved)
        )
    }

    @Test
    fun newEndpointsSurfaceDecoded401404And409ErrorEnvelopes() = runBlocking {
        // 401 authentication_required on the inbox stream.
        server.enqueue(errorResponse(401, "authentication_required", "Pair again."))
        val auth = expectFailure { client.inboxEvents().collect() }
        assertTrue(auth is AidenRemoteClientException.Server)
        assertEquals(401, (auth as AidenRemoteClientException.Server).statusCode)
        assertEquals(AidenRemoteErrorCode.AUTHENTICATION_REQUIRED, auth.body.code)
        server.takeRequest(5, TimeUnit.SECONDS)!!

        // 404 not_found on a Bot attachment upload.
        server.enqueue(errorResponse(404, "not_found", "No such Bot."))
        val notFound = expectFailure {
            client.uploadBotAttachment(
                "bot_missing",
                AidenAttachmentUpload.Text(name = "notes.md", mimeType = "text/markdown", text = "# Notes")
            )
        }
        assertTrue(notFound is AidenRemoteClientException.Server)
        assertEquals(404, (notFound as AidenRemoteClientException.Server).statusCode)
        assertEquals(AidenRemoteErrorCode.NOT_FOUND, notFound.body.code)
        server.takeRequest(5, TimeUnit.SECONDS)!!

        // 409 revision_conflict on a scheduled task update.
        server.enqueue(errorResponse(409, "revision_conflict", "Task changed."))
        val mutation = AidenScheduledTaskMutation(
            name = "Daily",
            schedule = "0 8 * * *",
            timezone = "UTC",
            mode = AidenScheduledTaskMode.LLM,
            permission = AidenScheduledTaskPermission.READ_ONLY,
            prompt = "Summarize",
            notify = true
        )
        val conflict = expectFailure {
            client.updateScheduledTask("task_fixture_01", "rev_old", mutation)
        }
        assertTrue(conflict is AidenRemoteClientException.Server)
        assertEquals(409, (conflict as AidenRemoteClientException.Server).statusCode)
        assertEquals(AidenRemoteErrorCode.REVISION_CONFLICT, conflict.body.code)
        server.takeRequest(5, TimeUnit.SECONDS)!!

        // Duplicate JSON keys are rejected before decoding.
        server.enqueue(jsonResponse("""{"dates":[],"dates":[]}"""))
        val duplicate = expectFailure { client.previewSchedule("0 9 * * *", "UTC") }
        assertTrue(duplicate is AidenRemoteContractException.DuplicateJsonKey)
        server.takeRequest(5, TimeUnit.SECONDS)!!
        Unit
    }

    @Test
    fun capabilityNegotiationRequestsAgentSliderAndSeamlessSyncGrants() = runBlocking {
        assertEquals(
            setOf(AidenRemoteCapability.PUSH_ALERTS),
            AidenRemoteCapability.ANDROID_REQUEST_EXCLUSIONS
        )
        val base = listOf(
            AidenRemoteCapability.SERVER_READ,
            AidenRemoteCapability.CHAT_READ,
            AidenRemoteCapability.BOT_READ,
            AidenRemoteCapability.BOT_WRITE,
            AidenRemoteCapability.SCHEDULE_READ,
            AidenRemoteCapability.SCHEDULE_WRITE,
            AidenRemoteCapability.GIT_READ
        )
        val optIns = listOf(
            AidenRemoteCapability.CHAT_AGENT_SLIDER,
            AidenRemoteCapability.INBOX_EVENTS,
            AidenRemoteCapability.RUNS_PROMPT_SNAPSHOT,
            AidenRemoteCapability.LIVE_VOICE
        )
        for (capability in optIns) assertTrue(AidenRemoteCapability.REQUESTABLE.contains(capability))
        val offering = AidenServer(
            instanceId = "test_instance",
            name = "Mac",
            capabilities = base,
            serverCapabilities = base + optIns
        )
        val installation = AidenInstallation(
            instanceId = "test_instance",
            deviceId = "test_device",
            name = "Mac",
            endpoint = "https://aiden.test/api/aiden/v1",
            serverSpkiSha256 = "sha256/test",
            deviceCapabilities = base,
            serverCapabilities = base,
            createdAt = Instant.parse("2026-11-01T09:00:00Z")
        )
        for (capability in optIns) {
            assertTrue(aidenTestWouldRequest(offering, installation, capability))
            assertFalse(aidenProgressCapabilitiesToRequest(offering, installation).contains(capability))
        }

        val granted = base + optIns
        val capsJson = JsonArray(granted.map { JsonPrimitive(it.rawValue) }).toString()
        server.enqueue(jsonResponse("""{"capabilities":$capsJson}"""))
        server.enqueue(
            jsonResponse(
                """{"protocolVersion":1,"instanceId":"test_instance","name":"Mac","appVersion":"1.0.0","connectionMode":"lan","serverTime":"2026-11-01T09:00:00.000Z","capabilities":$capsJson,"serverCapabilities":$capsJson}"""
            )
        )
        val negotiated = requireNotNull(aidenNegotiateForTest(client, offering, installation))
        val ask = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("/api/aiden/v1/device/capabilities", ask.path)
        val accepts = bodyObject(ask).getValue("accepts").jsonArray.map { it.jsonPrimitive.content }.toSet()
        for (capability in optIns) assertTrue("missing ${capability.rawValue}", accepts.contains(capability.rawValue))
        assertTrue(negotiated.granted.orEmpty().containsAll(optIns))
        server.takeRequest(5, TimeUnit.SECONDS)!!
        Unit
    }
}
