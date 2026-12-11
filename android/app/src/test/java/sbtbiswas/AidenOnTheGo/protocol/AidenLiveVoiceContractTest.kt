package sbtbiswas.AidenOnTheGo.protocol

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class AidenLiveVoiceContractTest {
    private val root by lazy {
        val text = requireNotNull(javaClass.classLoader?.getResourceAsStream("contract.json")).bufferedReader().use { it.readText() }
        Json.parseToJsonElement(text).jsonObject
    }
    private val section get() = root.getValue("liveVoice").jsonObject

    private fun json(text: String): JsonObject = Json.parseToJsonElement(text).jsonObject

    private fun refuses(block: () -> Unit) {
        val failure = runCatching(block).exceptionOrNull()
        assertTrue("expected a contract refusal, got $failure", failure is AidenRemoteContractException.ProtocolViolation)
    }

    @Test
    fun theSharedFixtureDecodesStatusSessionAndEvents() {
        assertEquals(75, root.getValue("contractRevision").jsonPrimitive.content.toInt())
        assertEquals(AidenRemoteCapability.LIVE_VOICE.rawValue, section.getValue("capability").jsonPrimitive.content)

        assertEquals(AidenLiveVoiceStatus.Available(camera = true, maxDurationSeconds = 900), AidenLiveVoiceWire.status(section.getValue("status").jsonObject))
        val unavailable = AidenLiveVoiceWire.status(section.getValue("statusUnavailable").jsonObject)
        assertEquals("google_oauth_unsupported", (unavailable as AidenLiveVoiceStatus.Unavailable).reason)

        val session = AidenLiveVoiceWire.start(section.getValue("start").jsonObject)
        assertEquals("live_fixture_session_000001", session.sessionId)
        // 40 ms of 16 kHz mono 16-bit audio is 1,280 bytes; a post holds ten of them.
        assertEquals(40, session.chunkMs)
        assertEquals(10, session.maxBytesPerPost / (session.chunkMs * 32))

        val events = section.getValue("events").jsonArray.map { AidenLiveVoiceWire.event(it.jsonObject) }
        assertEquals(AidenLiveVoiceEvent.Ready, events.first())
        assertEquals(AidenLiveVoiceEvent.Ended("user", null), events.last())
        val captions = events.filterIsInstance<AidenLiveVoiceEvent.Caption>()
        // A later frame for the same line replaces it: the last final text per line is what shows.
        val shown = captions.groupBy { it.line }.mapValues { (_, frames) -> frames.last() }
        assertEquals("What's on my calendar today?", shown.getValue(1).text)
        assertEquals("model", shown.getValue(2).role)
        assertTrue(shown.values.all { it.final })
        assertTrue(events.any { it == AidenLiveVoiceEvent.Interrupted })
    }

    @Test
    fun aStatusOrSessionThatNamesAModelOrAnotherFormatIsRefused() {
        refuses { AidenLiveVoiceWire.status(json("""{"available":true,"camera":true,"maxDurationSeconds":900,"model":"x"}""")) }
        refuses { AidenLiveVoiceWire.status(json("""{"available":"yes","camera":true,"maxDurationSeconds":900}""")) }
        refuses { AidenLiveVoiceWire.status(json("""{"available":false,"reason":"rate_limited","message":"no"}""")) }

        val start = section.getValue("start").jsonObject
        refuses { AidenLiveVoiceWire.start(JsonObject(start + ("sessionId" to JsonPrimitive("chat_000000000000000001")))) }
        val wrongRate = JsonObject(start.getValue("input").jsonObject + ("sampleRate" to JsonPrimitive(48_000)))
        refuses { AidenLiveVoiceWire.start(JsonObject(start + ("input" to wrongRate))) }
        val partialChunk = JsonObject(start.getValue("input").jsonObject + ("maxBytesPerPost" to JsonPrimitive(12_000)))
        refuses { AidenLiveVoiceWire.start(JsonObject(start + ("input" to partialChunk))) }
        refuses { AidenLiveVoiceWire.start(JsonObject(start + ("voice" to JsonPrimitive("Puck")))) }
    }

    @Test
    fun eventsOutsideTheContractAreRefused() {
        refuses { AidenLiveVoiceWire.event(json("""{"type":"audio","data":"not base64!"}""")) }
        refuses { AidenLiveVoiceWire.event(json("""{"type":"audio","data":"AAA"}""")) }
        refuses { AidenLiveVoiceWire.event(json("""{"type":"caption","line":0,"role":"user","text":"hi","final":true}""")) }
        refuses { AidenLiveVoiceWire.event(json("""{"type":"caption","line":1,"role":"system","text":"hi","final":true}""")) }
        refuses { AidenLiveVoiceWire.event(json("""{"type":"caption","line":1,"role":"user","text":"${"a".repeat(2_001)}","final":true}""")) }
        refuses { AidenLiveVoiceWire.event(json("""{"type":"ended","reason":"crashed"}""")) }
        refuses { AidenLiveVoiceWire.event(json("""{"type":"ready","extra":1}""")) }
        refuses { AidenLiveVoiceWire.event(json("""{"type":"tool_call"}""")) }

        val ended = AidenLiveVoiceWire.event(json("""{"type":"ended","reason":"failed","message":"The Live call could not start."}"""))
        assertEquals("The Live call could not start.", (ended as AidenLiveVoiceEvent.Ended).message)
        assertNull((AidenLiveVoiceWire.event(json("""{"type":"ended","reason":"idle"}""")) as AidenLiveVoiceEvent.Ended).message)
    }
}
