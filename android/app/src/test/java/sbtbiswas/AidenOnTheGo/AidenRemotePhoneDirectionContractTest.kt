package sbtbiswas.AidenOnTheGo

import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import okhttp3.OkHttpClient
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Before
import org.junit.Test
import sbtbiswas.AidenOnTheGo.features.remote.aidenRequestRevision71Capability
import sbtbiswas.AidenOnTheGo.models.*
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.protocol.AidenBotContractException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import java.time.Instant
import java.util.concurrent.TimeUnit

/** Contract revision 71, the phone direction batch, read from the shared fixture. */
class AidenRemotePhoneDirectionContractTest {
    private lateinit var server: MockWebServer
    private lateinit var client: AidenRemoteClient
    private val wire = AidenBotWireJson.json
    private val plain = Json { ignoreUnknownKeys = true; explicitNulls = false }

    private val root: JsonObject by lazy {
        Json.parseToJsonElement(javaClass.classLoader!!.getResource("contract.json")!!.readText()).jsonObject
    }
    private val section: JsonObject get() = root.getValue("phoneDirection").jsonObject
    private fun part(key: String): JsonObject = section.getValue(key).jsonObject
    private fun JsonObject.with(key: String, value: kotlinx.serialization.json.JsonElement?): JsonObject =
        JsonObject(if (value == null) this - key else this + (key to value))

    @Before
    fun setup() {
        server = MockWebServer()
        server.start()
        val installation = AidenInstallation(
            instanceId = "inst_71", deviceId = "dev_71", name = "Mac",
            endpoint = server.url("/api/aiden/v1").toString(), serverSpkiSha256 = "sha256/test",
            deviceCapabilities = listOf(AidenRemoteCapability.BOT_READ, AidenRemoteCapability.SCHEDULE_READ),
            serverCapabilities = listOf(AidenRemoteCapability.BOT_READ, AidenRemoteCapability.SCHEDULE_READ),
            createdAt = Instant.parse("2026-11-27T12:00:00Z")
        )
        client = AidenRemoteClient(installation = installation, credential = "test_credential_71", customOkHttpClient = OkHttpClient())
    }

    @After
    fun tearDown() {
        server.shutdown()
    }

    @Test
    fun theOptInsAreNamedAndEachIsAskedForAlone() = runBlocking {
        assertEquals(74, root.getValue("contractRevision").jsonPrimitive.int)
        assertEquals(
            listOf(AidenRemoteCapability.BOT_LAST_ACTIVE, AidenRemoteCapability.BOT_MEMORY_TEXT),
            section.getValue("capabilities").jsonArray.map { AidenRemoteCapability(it.jsonPrimitive.content) }
        )
        val base = listOf(AidenRemoteCapability.SERVER_READ, AidenRemoteCapability.BOT_READ)
        for (capability in listOf(AidenRemoteCapability.BOT_LAST_ACTIVE, AidenRemoteCapability.BOT_MEMORY_TEXT)) {
            assertFalse(AidenRemoteCapability.V1_KNOWN.contains(capability))
            assertTrue(AidenRemoteCapability.NEGOTIABLE.contains(capability))
            val offering = AidenServer(instanceId = "inst_71", name = "Mac", capabilities = base, serverCapabilities = base + capability)
            val installation = AidenInstallation(
                instanceId = "inst_71", deviceId = "dev_71", name = "Mac",
                endpoint = "https://aiden.test/api/aiden/v1", serverSpkiSha256 = "sha256/test",
                deviceCapabilities = base, serverCapabilities = base, createdAt = Instant.parse("2026-11-27T12:00:00Z")
            )
            val granted = JsonArray((base + capability).map { JsonPrimitive(it.rawValue) })
            server.enqueue(MockResponse().setResponseCode(200).setBody("""{"capabilities":$granted}"""))
            server.enqueue(MockResponse().setResponseCode(200).setBody(
                """{"protocolVersion":1,"instanceId":"inst_71","name":"Mac","appVersion":"1.0.0","connectionMode":"lan","serverTime":"2026-11-27T12:00:00.000Z","capabilities":$granted,"serverCapabilities":$granted}"""
            ))
            val negotiated = requireNotNull(aidenRequestRevision71Capability(capability, client, offering, installation))
            val ask = server.takeRequest(5, TimeUnit.SECONDS)!!
            assertEquals("/api/aiden/v1/device/capabilities", ask.path)
            assertEquals(
                listOf(capability.rawValue),
                Json.parseToJsonElement(ask.body.readUtf8()).jsonObject.getValue("accepts").jsonArray.map { it.jsonPrimitive.content }
            )
            server.takeRequest(5, TimeUnit.SECONDS)
            assertEquals(base + capability, negotiated.granted)

            // A Mac that doesn't offer it is never asked.
            assertNull(aidenRequestRevision71Capability(capability, client, offering.copy(serverCapabilities = base), installation))
        }
    }

    @Test
    fun botSummaryCarriesRecencyAndToleratesALaterEnding() {
        val raw = part("botSummary")
        val summary = wire.decodeFromJsonElement(AidenBotSummary.serializer(), raw)
        assertEquals(Instant.parse("2026-08-18T18:44:00Z"), summary.lastActiveAt)
        assertEquals(AidenBotLastTurnEnd.FAILED, summary.lastTurnEnd)
        assertEquals(
            AidenBotLastTurnEnd.STOPPED,
            wire.decodeFromJsonElement(AidenBotSummary.serializer(), raw.with("lastTurnEnd", JsonPrimitive("stopped"))).lastTurnEnd
        )
        assertNull(wire.decodeFromJsonElement(AidenBotSummary.serializer(), raw.with("lastTurnEnd", JsonPrimitive("timed_out"))).lastTurnEnd)
        val older = wire.decodeFromJsonElement(AidenBotSummary.serializer(), raw.with("lastActiveAt", null).with("lastTurnEnd", null))
        assertNull(older.lastActiveAt)
        assertNull(older.lastTurnEnd)
        assertThrows(Exception::class.java) {
            wire.decodeFromJsonElement(AidenBotSummary.serializer(), raw.with("lastActiveAt", JsonPrimitive("yesterday")))
        }
        // An older summary encodes as it came, without the new keys.
        val encoded = wire.encodeToJsonElement(AidenBotSummary.serializer(), older).jsonObject
        assertFalse(encoded.containsKey("lastActiveAt"))
        assertFalse(encoded.containsKey("lastTurnEnd"))
    }

    @Test
    fun memoryUpdateCarriesTheSavedText() {
        val raw = part("memoryUpdate")
        val entry = wire.decodeFromJsonElement(AidenBotSessionEntry.serializer(), raw) as AidenBotSessionEntry.MemoryUpdate
        assertEquals("entry_20", entry.id)
        assertEquals("Prefers the weekly digest on Monday mornings.", entry.text)
        assertEquals(entry, wire.decodeFromJsonElement(AidenBotSessionEntry.serializer(), wire.encodeToJsonElement(AidenBotSessionEntry.serializer(), entry)))
        assertNull((wire.decodeFromJsonElement(AidenBotSessionEntry.serializer(), raw.with("text", null)) as AidenBotSessionEntry.MemoryUpdate).text)
        assertEquals(500, (wire.decodeFromJsonElement(AidenBotSessionEntry.serializer(), raw.with("text", JsonPrimitive("é".repeat(500)))) as AidenBotSessionEntry.MemoryUpdate).text?.length)
        for (bad in listOf(JsonPrimitive("é".repeat(501)), JsonPrimitive(""))) {
            assertThrows(Exception::class.java) { wire.decodeFromJsonElement(AidenBotSessionEntry.serializer(), raw.with("text", bad)) }
        }
    }

    @Test
    fun serverNamesItsHostAndAnUnreadableHostIsNull() = runBlocking {
        val raw = root.getValue("server").jsonObject
        fun serve(body: JsonObject): AidenServer = runBlocking {
            server.enqueue(MockResponse().setResponseCode(200).setBody(body.toString()))
            client.server().also { assertEquals("/api/aiden/v1/server", server.takeRequest(5, TimeUnit.SECONDS)!!.path) }
        }
        val mac = serve(raw).host
        assertEquals(AidenServerHost(AidenServerHost.Platform.DARWIN, AidenServerHost.Kind.DESKTOP), mac)
        assertTrue(mac!!.isMac)
        assertFalse(mac.isHeadlessServer)
        val linux = serve(raw.with("host", JsonObject(mapOf("platform" to JsonPrimitive("linux"), "kind" to JsonPrimitive("server"))))).host
        assertEquals(AidenServerHost(AidenServerHost.Platform.LINUX, AidenServerHost.Kind.SERVER), linux)
        assertEquals(
            AidenServerHost.Platform.OTHER,
            serve(raw.with("host", JsonObject(mapOf("platform" to JsonPrimitive("freebsd"), "kind" to JsonPrimitive("server"))))).host?.platform
        )
        assertNull(serve(raw.with("host", JsonObject(mapOf("platform" to JsonPrimitive("darwin"), "kind" to JsonPrimitive("toaster"))))).host)
        assertNull(serve(raw.with("host", JsonPrimitive("darwin"))).host)
        assertNull(serve(raw.with("host", null)).host)
    }

    @Test
    fun keepAwakeReadsAndSetsWithItsRevision() = runBlocking {
        val status = plain.decodeFromJsonElement(AidenKeepAwakeStatus.serializer(), part("keepAwake"))
        assertEquals(AidenKeepAwakeStatus("keep_awake_revision_2", supported = true, enabled = true, active = false), status)
        val unsupported = plain.decodeFromJsonElement(AidenKeepAwakeStatus.serializer(), part("keepAwakeUnsupported"))
        assertFalse(unsupported.enabled)
        assertNull(unsupported.active)
        assertThrows(Exception::class.java) {
            plain.decodeFromJsonElement(AidenKeepAwakeStatus.serializer(), part("keepAwakeUnsupported").with("enabled", JsonPrimitive(true)))
        }

        server.enqueue(MockResponse().setResponseCode(200).setBody(part("keepAwake").toString()))
        assertEquals(status, client.keepAwake())
        val read = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("GET", read.method)
        assertEquals("/api/aiden/v1/server/keep-awake", read.path)

        server.enqueue(MockResponse().setResponseCode(200).setBody(part("keepAwakeUnsupported").toString()))
        client.updateKeepAwake(status.revision, enabled = false)
        val write = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("PATCH", write.method)
        assertEquals("/api/aiden/v1/server/keep-awake", write.path)
        assertEquals("keep_awake_revision_2", write.getHeader("If-Match"))
        assertEquals(part("keepAwakeUpdate"), Json.parseToJsonElement(write.body.readUtf8()))

        try {
            client.updateKeepAwake("", enabled = true)
            fail("An empty revision must not be sent.")
        } catch (_: AidenRemoteClientException.InvalidResponse) {
        }
        assertEquals(2, server.requestCount)
    }

    @Test
    fun botSpendingListsEachBotThatSpentThisPeriod() = runBlocking {
        server.enqueue(MockResponse().setResponseCode(200).setBody(part("botSpending").toString()))
        val list = client.botSpending()
        assertEquals("/api/aiden/v1/spending/bots?period=current", server.takeRequest(5, TimeUnit.SECONDS)!!.path)
        assertEquals(Instant.parse("2026-10-15T00:00:00Z"), list.periodStart)
        assertEquals(listOf("bot_fixture_01", "bot_fixture_02"), list.bots.map { it.botId })
        val capped = requireNotNull(list.rowForBot("bot_fixture_01"))
        assertEquals(20.4, capped.spentUsd, 0.0001)
        assertEquals(20.0, capped.limitUsd!!, 0.0001)
        assertEquals(Instant.parse("2026-11-15T00:00:00Z"), capped.periodEnd)
        assertNull(requireNotNull(list.rowForBot("bot_fixture_02")).limitUsd)
        assertNull(list.rowForBot("bot_without_spend"))

        val row = part("botSpending").getValue("bots").jsonArray[0].jsonObject
        val rejected = listOf(
            row.with("spentUsd", JsonPrimitive(0)),
            row.with("spentUsd", JsonPrimitive(-1)),
            row.with("limitUsd", null),
            row.with("periodEnd", JsonPrimitive("2026-10-01T00:00:00.000Z"))
        ).map { JsonObject(mapOf("bots" to JsonArray(listOf(it)))) } +
            JsonObject(mapOf("bots" to JsonArray(listOf(row, row))))
        for (body in rejected) {
            server.enqueue(MockResponse().setResponseCode(200).setBody(body.toString()))
            try {
                client.botSpending()
                fail("Expected $body to be refused.")
            } catch (_: AidenRemoteClientException) {
            } catch (_: AidenBotContractException) {
            }
        }
        server.enqueue(MockResponse().setResponseCode(200).setBody("""{"bots":[]}"""))
        assertEquals(emptyList<AidenBotSpendRow>(), client.botSpending().bots)
    }

    @Test
    fun workspaceArtifactsListAndOpenOneAsADocument() = runBlocking {
        server.enqueue(MockResponse().setResponseCode(200).setBody(part("workspaceArtifacts").toString()))
        val list = client.workspaceArtifacts("workspace-1")
        assertEquals("/api/aiden/v1/workspaces/workspace-1/artifacts", server.takeRequest(5, TimeUnit.SECONDS)!!.path)
        assertEquals(listOf("Release checklist", "Weekly metrics"), list.artifacts.map { it.title })
        assertEquals(AidenWorkspaceArtifactSummary.PAGE, list.artifacts.first().kind)
        assertFalse(list.truncated)

        val page = part("workspaceArtifacts").getValue("artifacts").jsonArray[0].jsonObject
        val newer = plain.decodeFromJsonElement(
            AidenWorkspaceArtifactList.serializer(),
            JsonObject(mapOf("artifacts" to JsonArray(listOf(page.with("kind", JsonPrimitive("board")))), "truncated" to JsonPrimitive(true)))
        )
        assertEquals("board", newer.artifacts.single().kind)
        assertTrue(newer.truncated)
        for (bad in listOf(page.with("id", JsonPrimitive("../notes")), page.with("title", JsonPrimitive("t".repeat(121))))) {
            assertThrows(Exception::class.java) {
                plain.decodeFromJsonElement(AidenWorkspaceArtifactList.serializer(), JsonObject(mapOf("artifacts" to JsonArray(listOf(bad)))))
            }
        }
        assertThrows(Exception::class.java) {
            plain.decodeFromJsonElement(AidenWorkspaceArtifactList.serializer(), JsonObject(mapOf("artifacts" to JsonArray(listOf(page, page)))))
        }

        val html = "<!doctype html><title>Release checklist</title>"
        server.enqueue(MockResponse().setResponseCode(200).setHeader("Content-Type", "text/html; charset=utf-8").setBody(html))
        assertEquals(html, client.workspaceArtifactDocument("workspace-1", "artifact_fixture_02", AidenVisualDocumentScheme.DARK, "aiden"))
        val document = server.takeRequest(5, TimeUnit.SECONDS)!!
        assertEquals("/api/aiden/v1/workspaces/workspace-1/artifacts/artifact_fixture_02/document?scheme=dark&theme=aiden", document.path)
        assertEquals("text/html", document.getHeader("Accept"))

        // A path-like id never leaves the phone.
        try {
            client.workspaceArtifactDocument("workspace-1", "a/b", AidenVisualDocumentScheme.LIGHT, "aiden")
            fail("A path-like artifact id must be refused.")
        } catch (_: AidenRemoteClientException.InvalidResponse) {
        }
        assertEquals(2, server.requestCount)
    }

    @Test
    fun usageReadsTheCalendarMonth() = runBlocking {
        server.enqueue(MockResponse().setResponseCode(500).setBody(
            """{"error":{"code":"internal_error","message":"Stop here.","requestId":"req_71","retryable":false}}"""
        ))
        try {
            client.usage("month")
            fail("The stub answers 500.")
        } catch (_: AidenRemoteClientException) {
        }
        assertEquals("/api/aiden/v1/usage?range=month", server.takeRequest(5, TimeUnit.SECONDS)!!.path)
    }
}
