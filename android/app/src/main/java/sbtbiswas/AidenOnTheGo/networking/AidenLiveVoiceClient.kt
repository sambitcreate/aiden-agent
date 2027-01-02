package sbtbiswas.AidenOnTheGo.networking

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.callbackFlow
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import okhttp3.Call
import okhttp3.Callback
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Response
import sbtbiswas.AidenOnTheGo.protocol.AidenLiveVoiceEvent
import sbtbiswas.AidenOnTheGo.protocol.AidenLiveVoiceSession
import sbtbiswas.AidenOnTheGo.protocol.AidenLiveVoiceStatus
import sbtbiswas.AidenOnTheGo.protocol.AidenLiveVoiceWire
import sbtbiswas.AidenOnTheGo.protocol.AidenRawJsonDuplicateKeyScanner
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteContractException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteProtocol
import sbtbiswas.AidenOnTheGo.protocol.AidenRetryAfter
import sbtbiswas.AidenOnTheGo.protocol.AidenSSEParserException
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.io.InputStream
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.TimeUnit
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException

/**
 * The Remote routes a Live call uses (contract revision 72, `live:voice`). The
 * computer holds the call with its own Google credential; this phone streams
 * microphone audio up and plays the replies it relays back.
 */
interface AidenLiveVoiceTransport {
    suspend fun checkAvailability(): AidenLiveVoiceStatus

    /**
     * Starts a call (`POST /live/sessions`). Revision 72 accepts only an empty
     * JSON object: the computer picks the model, voice and limits.
     */
    suspend fun startSession(): AidenLiveVoiceSession

    /** `GET /live/sessions/{id}/events`: one cold SSE flow per call. */
    fun openEventStream(sessionId: String): Flow<AidenLiveVoiceEvent>

    /** Whole PCM chunks of 16 kHz mono 16-bit audio, at most the session's `maxBytesPerPost`. */
    suspend fun sendAudioChunk(sessionId: String, pcmBytes: ByteArray)

    /** One bounded JPEG still, only when the session allows the camera. */
    suspend fun sendFrame(sessionId: String, jpeg: ByteArray)

    /**
     * Asks the call to stop the current reply. Contract revision 72 has no
     * interrupt route: the host flushes playback when the person speaks over a
     * reply. The phone clears its own playback queue at once and this signal is
     * a local no-op for the real transport; demo transports may script it.
     */
    suspend fun sendInterrupt(sessionId: String)

    /** `DELETE /live/sessions/{id}`, idempotent on the host. */
    suspend fun endSession(sessionId: String)
}

/**
 * [AidenLiveVoiceTransport] over one paired computer's [AidenRemoteClient].
 * Request paths, status codes, headers and strict decoders follow revision 72
 * of the Live voice contract.
 */
class AidenRemoteLiveVoiceTransport(private val client: AidenRemoteClient) : AidenLiveVoiceTransport {
    private val requestClient: OkHttpClient by lazy {
        client.customOkHttpClient ?: client.simulatorStreamingClient.newBuilder()
            .connectTimeout(15, TimeUnit.SECONDS)
            .readTimeout(60, TimeUnit.SECONDS)
            .writeTimeout(30, TimeUnit.SECONDS)
            .callTimeout(90, TimeUnit.SECONDS)
            .build()
    }

    /**
     * The pinned client with no read or call timeout, so a call's event stream
     * stays open while the screen is still. It shares the pooled connection
     * and TLS trust of [AidenRemoteClient].
     */
    private val streamingClient: OkHttpClient get() = client.simulatorStreamingClient

    private val sessions = ConcurrentHashMap<String, AidenLiveVoiceSession>()

    override suspend fun checkAvailability(): AidenLiveVoiceStatus {
        val bytes = execute(
            method = "GET",
            path = "/live",
            acceptedStatus = setOf(200),
            maximumResponseBytes = AidenRemoteProtocol.MAX_JSON_BODY_BYTES
        )
        return AidenLiveVoiceWire.status(decodeJsonObject(bytes, "Live voice status"))
    }

    override suspend fun startSession(): AidenLiveVoiceSession {
        val bytes = execute(
            method = "POST",
            path = "/live/sessions",
            acceptedStatus = setOf(201),
            body = "{}".toByteArray(Charsets.UTF_8),
            contentType = "application/json",
            maximumResponseBytes = AidenRemoteProtocol.MAX_JSON_BODY_BYTES
        )
        val session = AidenLiveVoiceWire.start(decodeJsonObject(bytes, "Live voice session"))
        sessions[session.sessionId] = session
        return session
    }

    override suspend fun sendAudioChunk(sessionId: String, pcmBytes: ByteArray) {
        if (!isLiveSessionId(sessionId)) throw AidenRemoteClientException.InvalidResponse()
        val session = sessions[sessionId]
        val maxBytes = session?.maxBytesPerPost ?: DEFAULT_MAX_AUDIO_POST_BYTES
        val chunkBytes = session?.let(::liveVoiceChunkBytes) ?: DEFAULT_CHUNK_BYTES
        if (chunkBytes <= 0 ||
            pcmBytes.isEmpty() ||
            pcmBytes.size % 2 != 0 ||
            pcmBytes.size > maxBytes ||
            pcmBytes.size % chunkBytes != 0
        ) {
            throw AidenRemoteClientException.InvalidResponse()
        }
        execute(
            method = "POST",
            path = "/live/sessions/$sessionId/audio",
            acceptedStatus = setOf(204),
            body = pcmBytes,
            contentType = "application/octet-stream",
            maximumResponseBytes = MAX_EMPTY_RESPONSE_BYTES
        )
    }

    override suspend fun sendFrame(sessionId: String, jpeg: ByteArray) {
        if (!isLiveSessionId(sessionId)) throw AidenRemoteClientException.InvalidResponse()
        if (jpeg.isEmpty() || jpeg.size > MAX_FRAME_BYTES) {
            throw AidenRemoteClientException.InvalidResponse()
        }
        execute(
            method = "POST",
            path = "/live/sessions/$sessionId/frames",
            acceptedStatus = setOf(204),
            body = jpeg,
            contentType = "image/jpeg",
            maximumResponseBytes = MAX_EMPTY_RESPONSE_BYTES
        )
    }

    override suspend fun sendInterrupt(sessionId: String) {
        if (!isLiveSessionId(sessionId)) throw AidenRemoteClientException.InvalidResponse()
        // Revision 72 has no interrupt route: barge-in is server-driven and the
        // phone drops queued playback immediately. Sending audio is the signal.
    }

    override suspend fun endSession(sessionId: String) {
        if (!isLiveSessionId(sessionId)) throw AidenRemoteClientException.InvalidResponse()
        try {
            execute(
                method = "DELETE",
                path = "/live/sessions/$sessionId",
                acceptedStatus = setOf(204),
                maximumResponseBytes = MAX_EMPTY_RESPONSE_BYTES
            )
        } finally {
            sessions.remove(sessionId)
        }
    }

    override fun openEventStream(sessionId: String): Flow<AidenLiveVoiceEvent> {
        if (!isLiveSessionId(sessionId)) {
            return flow { throw AidenRemoteClientException.InvalidResponse() }
        }
        return callbackFlow {
            val credential = client.credential
            if (credential.isNullOrEmpty()) {
                close(AidenRemoteClientException.MissingCredential)
                return@callbackFlow
            }
            val request = Request.Builder()
                .url("${client.endpoint}/live/sessions/$sessionId/events")
                .addHeader("Aiden-Protocol-Version", "1")
                .addHeader("Accept", "text/event-stream")
                .addHeader("Authorization", "Bearer $credential")
                .get()
                .build()
            val call = streamingClient.newCall(request)
            val readerJob = launch(Dispatchers.IO) {
                try {
                    call.execute().use { response ->
                        if (response.code != 200) {
                            val bytes = try {
                                readBounded(response.body?.byteStream(), AidenRemoteProtocol.MAX_JSON_BODY_BYTES)
                            } catch (_: Exception) {
                                ByteArray(0)
                            }
                            throw AidenRemoteClient.parseError(
                                response.code,
                                bytes,
                                AidenRetryAfter.parseHeader(response.header("Retry-After"))
                            )
                        }
                        val body = response.body ?: throw AidenRemoteClientException.InvalidResponse()
                        val mediaType = body.contentType()
                        if (mediaType == null ||
                            !mediaType.type.equals("text", ignoreCase = true) ||
                            !mediaType.subtype.equals("event-stream", ignoreCase = true)
                        ) {
                            throw AidenRemoteClientException.InvalidResponse()
                        }
                        val reader = BoundedUtf8LineReader(
                            body.byteStream(),
                            MAX_LIVE_VOICE_SSE_FRAME_BYTES
                        )
                        val parser = LiveVoiceSseParser()
                        while (isActive) {
                            val line = reader.readLine() ?: break
                            val event = parser.consume(line) ?: continue
                            send(event)
                        }
                        sessions.remove(sessionId)
                        close()
                    }
                } catch (error: CancellationException) {
                    throw error
                } catch (error: Exception) {
                    if (isActive) close(error)
                } finally {
                    sessions.remove(sessionId)
                }
            }
            awaitClose {
                call.cancel()
                readerJob.cancel()
                sessions.remove(sessionId)
            }
        }
    }

    private suspend fun execute(
        method: String,
        path: String,
        acceptedStatus: Set<Int>,
        maximumResponseBytes: Int,
        body: ByteArray? = null,
        contentType: String? = null,
        accept: String = "application/json"
    ): ByteArray = withContext(Dispatchers.IO) {
        val credential = client.credential
        if (credential.isNullOrEmpty()) {
            throw AidenRemoteClientException.MissingCredential
        }
        val builder = Request.Builder()
            .url("${client.endpoint}$path")
            .addHeader("Aiden-Protocol-Version", "1")
            .addHeader("Accept", accept)
            .addHeader("Authorization", "Bearer $credential")
        val mediaType = contentType?.toMediaType()
        val requestBody = when {
            body != null -> body.toRequestBody(mediaType)
            method == "POST" -> ByteArray(0).toRequestBody("application/json".toMediaType())
            else -> null
        }
        when (method) {
            "GET" -> builder.get()
            "POST" -> builder.post(requestBody ?: ByteArray(0).toRequestBody("application/json".toMediaType()))
            "DELETE" -> if (requestBody != null) builder.delete(requestBody) else builder.delete()
            else -> throw AidenRemoteClientException.InvalidResponse()
        }
        val response = try {
            requestClient.awaitResponse(builder.build(), acceptedStatus, maximumResponseBytes)
        } catch (error: CancellationException) {
            throw error
        } catch (error: IOException) {
            throw error
        }
        if (response.code !in acceptedStatus) {
            throw AidenRemoteClient.parseError(
                response.code,
                response.bytes,
                response.retryAfterHeaderSeconds
            )
        }
        response.bytes
    }
}

private const val DEFAULT_CHUNK_BYTES = 1_280
private const val DEFAULT_MAX_AUDIO_POST_BYTES = 12_800
private const val MAX_FRAME_BYTES = 1_000_000
private const val MAX_EMPTY_RESPONSE_BYTES = 1_024
private const val MAX_LIVE_VOICE_SSE_FRAME_BYTES = 160 * 1_024
private val LIVE_SESSION_ID = Regex("^live_[A-Za-z0-9_-]{16,64}$")

private fun isLiveSessionId(value: String): Boolean = LIVE_SESSION_ID.matches(value)

private fun liveVoiceChunkBytes(session: AidenLiveVoiceSession): Int {
    val chunkBytes = session.chunkMs.toLong() * AidenLiveVoiceWire.INPUT_SAMPLE_RATE.toLong() / 1_000L * 2L
    if (chunkBytes !in 1L..session.maxBytesPerPost.toLong()) return 0
    return chunkBytes.toInt()
}

private fun decodeJsonObject(bytes: ByteArray, label: String): JsonObject {
    if (bytes.isEmpty()) throw AidenRemoteContractException.InvalidJson("Empty $label")
    AidenRawJsonDuplicateKeyScanner.validate(bytes)
    val parsed = try {
        Json.parseToJsonElement(String(bytes, Charsets.UTF_8))
    } catch (_: Exception) {
        throw AidenRemoteContractException.InvalidJson("Invalid JSON in $label")
    }
    return parsed as? JsonObject
        ?: throw AidenRemoteContractException.InvalidJson("Expected $label object")
}

private data class LiveHttpResponse(
    val code: Int,
    val bytes: ByteArray,
    val retryAfterHeaderSeconds: Int?
)

private suspend fun OkHttpClient.awaitResponse(
    request: Request,
    acceptedStatus: Set<Int>,
    maximumBytes: Int
): LiveHttpResponse =
    suspendCancellableCoroutine { continuation ->
        val call = newCall(request)
        continuation.invokeOnCancellation { call.cancel() }
        call.enqueue(object : Callback {
            override fun onResponse(call: Call, response: Response) {
                try {
                    val result = response.use { resultResponse ->
                        val limit = if (resultResponse.code in acceptedStatus) {
                            maximumBytes
                        } else {
                            AidenRemoteProtocol.MAX_JSON_BODY_BYTES
                        }
                        val bytes = readBounded(resultResponse.body?.byteStream(), limit)
                        LiveHttpResponse(
                            code = resultResponse.code,
                            bytes = bytes,
                            retryAfterHeaderSeconds = AidenRetryAfter.parseHeader(resultResponse.header("Retry-After"))
                        )
                    }
                    if (continuation.isActive) continuation.resume(result)
                } catch (error: Exception) {
                    if (continuation.isActive) continuation.resumeWithException(error)
                }
            }

            override fun onFailure(call: Call, e: IOException) {
                if (continuation.isActive) continuation.resumeWithException(e)
            }
        })
    }

private fun readBounded(stream: InputStream?, maximumBytes: Int): ByteArray {
    if (stream == null) return ByteArray(0)
    val output = ByteArrayOutputStream(minOf(maximumBytes, 16 * 1024))
    val buffer = ByteArray(16 * 1024)
    var total = 0
    stream.use { input ->
        while (true) {
            val read = input.read(buffer)
            if (read < 0) break
            total += read
            if (total > maximumBytes) throw AidenRemoteContractException.PayloadTooLarge
            output.write(buffer, 0, read)
        }
    }
    return output.toByteArray()
}

/**
 * Reads UTF-8 lines from an SSE body without ever buffering more than [maxLineBytes]
 * for one line, so a host that never sends a newline cannot grow memory without bound.
 */
private class BoundedUtf8LineReader(
    private val input: InputStream,
    private val maxLineBytes: Int
) {
    private val readBuffer = ByteArray(8 * 1_024)
    private var readStart = 0
    private var readEnd = 0
    private var skipLeadingLf = false
    private val lineBytes = ByteArrayOutputStream(1_024)

    fun readLine(): String? {
        lineBytes.reset()
        var sawAny = false
        while (true) {
            if (readStart >= readEnd) {
                val count = input.read(readBuffer)
                if (count < 0) {
                    if (!sawAny) return null
                    return decodeLine()
                }
                if (count == 0) continue
                readStart = 0
                readEnd = count
            }
            while (readStart < readEnd) {
                val byte = readBuffer[readStart++]
                if (byte == '\n'.code.toByte()) {
                    if (skipLeadingLf) {
                        skipLeadingLf = false
                        continue
                    }
                    return decodeLine()
                }
                sawAny = true
                if (byte == '\r'.code.toByte()) {
                    skipLeadingLf = true
                    return decodeLine()
                }
                skipLeadingLf = false
                if (lineBytes.size() >= maxLineBytes) {
                    throw AidenSSEParserException.FrameTooLarge
                }
                lineBytes.write(byte.toInt())
            }
        }
    }

    private fun decodeLine(): String {
        val bytes = lineBytes.toByteArray()
        return String(bytes, Charsets.UTF_8)
    }
}

/**
 * `GET /live/sessions/{id}/events` frames carry no `id`: a call never resumes,
 * so a dropped stream ends it. One `data` JSON object per frame, optionally
 * named by `event`, and EOF discards any partial frame.
 */
private class LiveVoiceSseParser {
    private var eventName: String? = null
    private val dataLines = mutableListOf<String>()
    private var frameBytes = 0

    fun consume(line: String): AidenLiveVoiceEvent? {
        frameBytes += line.toByteArray(Charsets.UTF_8).size + 1
        if (frameBytes > MAX_LIVE_VOICE_SSE_FRAME_BYTES) {
            throw AidenSSEParserException.FrameTooLarge
        }
        if (line.isEmpty()) return finishFrame()
        if (line.startsWith(":")) return null
        val separator = line.indexOf(':')
        val field: String
        var value: String
        if (separator >= 0) {
            field = line.substring(0, separator)
            value = line.substring(separator + 1)
            if (value.startsWith(" ")) value = value.substring(1)
        } else {
            field = line
            value = ""
        }
        when (field) {
            "event" -> eventName = value
            "data" -> dataLines.add(value)
            else -> Unit
        }
        return null
    }

    private fun finishFrame(): AidenLiveVoiceEvent? {
        val name = eventName
        val data = dataLines.toList()
        eventName = null
        dataLines.clear()
        frameBytes = 0
        if (data.isEmpty()) {
            if (name == null) return null
            throw AidenSSEParserException.MissingData
        }
        val raw = data.joinToString("\n").toByteArray(Charsets.UTF_8)
        if (raw.size > MAX_LIVE_VOICE_SSE_FRAME_BYTES) {
            throw AidenRemoteContractException.PayloadTooLarge
        }
        AidenRawJsonDuplicateKeyScanner.validate(raw)
        val parsed = try {
            Json.parseToJsonElement(String(raw, Charsets.UTF_8))
        } catch (_: Exception) {
            throw AidenRemoteContractException.InvalidJson("Invalid Live voice event JSON")
        }
        val body = parsed as? JsonObject
            ?: throw AidenRemoteContractException.InvalidJson("Expected Live voice event object")
        val event = AidenLiveVoiceWire.event(body)
        if (name != null && name != liveVoiceWireType(event)) {
            throw AidenSSEParserException.EventNameMismatch
        }
        return event
    }

    private fun liveVoiceWireType(event: AidenLiveVoiceEvent): String = when (event) {
        AidenLiveVoiceEvent.Ready -> "ready"
        AidenLiveVoiceEvent.Interrupted -> "interrupted"
        AidenLiveVoiceEvent.TurnComplete -> "turn_complete"
        is AidenLiveVoiceEvent.Audio -> "audio"
        is AidenLiveVoiceEvent.Caption -> "caption"
        is AidenLiveVoiceEvent.Ended -> "ended"
    }
}
