package sbtbiswas.AidenOnTheGo.protocol

import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.longOrNull

/**
 * Revision 72 (`live:voice`): the computer holds a Live call with its own Google credential; a
 * phone sends 16 kHz microphone audio and plays the 24 kHz replies the host relays. This phone
 * decodes the shapes strictly but doesn't start calls yet, so it never asks for the grant.
 */
object AidenLiveVoiceWire {
    const val INPUT_SAMPLE_RATE = 16_000
    const val OUTPUT_SAMPLE_RATE = 24_000
    const val MAX_CAPTION_CHARACTERS = 2_000
    const val MAX_AUDIO_EVENT_BYTES = 96_000
    private const val MAX_MESSAGE = 240
    private val SESSION_ID = Regex("^live_[A-Za-z0-9_-]{16,64}$")
    private val BASE64 = Regex("^[A-Za-z0-9+/]*={0,2}$")

    val UNAVAILABLE_REASONS = setOf(
        "disabled", "missing_google_credential", "google_oauth_unsupported", "google_api_key_invalid", "unavailable"
    )
    val END_REASONS = setOf("user", "replaced", "time_limit", "idle", "revoked", "host_stopped", "failed")

    private fun fail(message: String): Nothing = throw AidenRemoteContractException.ProtocolViolation(message)

    private fun JsonObject.only(vararg keys: String, label: String) {
        val unknown = this.keys.firstOrNull { it !in keys }
        if (unknown != null) fail("$label has an unknown field.")
    }

    private fun JsonElement?.boolean(label: String): Boolean =
        ((this as? JsonPrimitive)?.takeIf { !it.isString }?.booleanOrNull) ?: fail("$label must be a boolean.")

    private fun JsonElement?.positive(label: String): Int {
        val value = (this as? JsonPrimitive)?.takeIf { !it.isString }?.longOrNull
        if (value == null || value <= 0 || value > Int.MAX_VALUE) fail("$label must be a positive integer.")
        return value.toInt()
    }

    private fun JsonElement?.text(max: Int, label: String): String {
        val primitive = this as? JsonPrimitive
        if (primitive == null || primitive is JsonNull || !primitive.isString) fail("$label must be text.")
        val value = primitive.content
        if (value.isEmpty() || value.length > max) fail("$label must be text of at most $max characters.")
        return value
    }

    private fun JsonElement?.member(values: Set<String>, label: String): String {
        val value = (this as? JsonPrimitive)?.takeIf { it.isString }?.content
        if (value == null || value !in values) fail("$label is not recognised.")
        return value
    }

    private fun JsonElement?.obj(label: String): JsonObject = this as? JsonObject ?: fail("$label must be an object.")

    fun status(body: JsonObject): AidenLiveVoiceStatus {
        val available = body["available"].boolean("Live voice status available")
        return if (available) {
            body.only("available", "camera", "maxDurationSeconds", label = "Live voice status")
            AidenLiveVoiceStatus.Available(
                camera = body["camera"].boolean("Live voice status camera"),
                maxDurationSeconds = body["maxDurationSeconds"].positive("Live voice status maxDurationSeconds")
            )
        } else {
            body.only("available", "reason", "message", label = "Live voice status")
            AidenLiveVoiceStatus.Unavailable(
                reason = body["reason"].member(UNAVAILABLE_REASONS, "Live voice status reason"),
                message = body["message"].text(MAX_MESSAGE, "Live voice status message")
            )
        }
    }

    private fun format(value: JsonElement?, label: String, sampleRate: Int, vararg extra: String): JsonObject {
        val format = value.obj(label)
        format.only("encoding", "sampleRate", "channels", *extra, label = label)
        val encoding = (format["encoding"] as? JsonPrimitive)?.takeIf { it.isString }?.content
        val rate = (format["sampleRate"] as? JsonPrimitive)?.takeIf { !it.isString }?.longOrNull
        val channels = (format["channels"] as? JsonPrimitive)?.takeIf { !it.isString }?.longOrNull
        if (encoding != "pcm_s16le" || rate != sampleRate.toLong() || channels != 1L) {
            fail("$label must be mono 16-bit PCM at $sampleRate Hz.")
        }
        return format
    }

    fun start(body: JsonObject): AidenLiveVoiceSession {
        body.only("sessionId", "input", "output", "camera", "maxDurationSeconds", label = "Live voice session")
        val sessionId = body["sessionId"].text(80, "Live voice sessionId")
        if (!SESSION_ID.matches(sessionId)) fail("Live voice sessionId is malformed.")
        val input = format(body["input"], "Live voice input", INPUT_SAMPLE_RATE, "chunkMs", "maxBytesPerPost")
        val chunkMs = input["chunkMs"].positive("Live voice input chunkMs")
        val maxBytesPerPost = input["maxBytesPerPost"].positive("Live voice input maxBytesPerPost")
        val chunkBytes = chunkMs.toLong() * INPUT_SAMPLE_RATE.toLong() / 1_000L * 2L
        if (chunkBytes !in 1L..maxBytesPerPost.toLong() || maxBytesPerPost.toLong() % chunkBytes != 0L) {
            fail("Live voice maxBytesPerPost must hold whole chunks.")
        }
        format(body["output"], "Live voice output", OUTPUT_SAMPLE_RATE)
        return AidenLiveVoiceSession(
            sessionId = sessionId,
            chunkMs = chunkMs,
            maxBytesPerPost = maxBytesPerPost,
            camera = body["camera"].boolean("Live voice session camera"),
            maxDurationSeconds = body["maxDurationSeconds"].positive("Live voice session maxDurationSeconds")
        )
    }

    fun event(body: JsonObject): AidenLiveVoiceEvent {
        return when ((body["type"] as? JsonPrimitive)?.takeIf { it.isString }?.content) {
            "ready" -> { body.only("type", label = "Live voice event"); AidenLiveVoiceEvent.Ready }
            "interrupted" -> { body.only("type", label = "Live voice event"); AidenLiveVoiceEvent.Interrupted }
            "turn_complete" -> { body.only("type", label = "Live voice event"); AidenLiveVoiceEvent.TurnComplete }
            "audio" -> {
                body.only("type", "data", label = "Live voice audio")
                val data = body["data"].text((MAX_AUDIO_EVENT_BYTES + 2) / 3 * 4, "Live voice audio data")
                if (!BASE64.matches(data) || data.length % 4 != 0) fail("Live voice audio data must be base64.")
                AidenLiveVoiceEvent.Audio(data)
            }
            "caption" -> {
                body.only("type", "line", "role", "text", "final", label = "Live voice caption")
                AidenLiveVoiceEvent.Caption(
                    line = body["line"].positive("Live voice caption line"),
                    role = body["role"].member(setOf("user", "model"), "Live voice caption role"),
                    text = body["text"].text(MAX_CAPTION_CHARACTERS, "Live voice caption text"),
                    final = body["final"].boolean("Live voice caption final")
                )
            }
            "ended" -> {
                body.only("type", "reason", "message", label = "Live voice ended")
                AidenLiveVoiceEvent.Ended(
                    reason = body["reason"].member(END_REASONS, "Live voice ended reason"),
                    message = body["message"]?.text(MAX_MESSAGE, "Live voice ended message")
                )
            }
            else -> fail("Live voice event type is not recognised.")
        }
    }
}

sealed class AidenLiveVoiceStatus {
    data class Available(val camera: Boolean, val maxDurationSeconds: Int) : AidenLiveVoiceStatus()
    data class Unavailable(val reason: String, val message: String) : AidenLiveVoiceStatus()
}

data class AidenLiveVoiceSession(
    val sessionId: String,
    val chunkMs: Int,
    val maxBytesPerPost: Int,
    val camera: Boolean,
    val maxDurationSeconds: Int
)

sealed class AidenLiveVoiceEvent {
    object Ready : AidenLiveVoiceEvent()
    object Interrupted : AidenLiveVoiceEvent()
    object TurnComplete : AidenLiveVoiceEvent()
    data class Audio(val data: String) : AidenLiveVoiceEvent()
    data class Caption(val line: Int, val role: String, val text: String, val final: Boolean) : AidenLiveVoiceEvent()
    data class Ended(val reason: String, val message: String?) : AidenLiveVoiceEvent()
}
