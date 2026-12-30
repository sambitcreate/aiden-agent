package sbtbiswas.AidenOnTheGo.networking

import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.DelicateCoroutinesApi
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.callbackFlow
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import okhttp3.Call
import okhttp3.Callback
import okhttp3.ConnectionPool
import okhttp3.CookieJar
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.MediaType
import okhttp3.RequestBody
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Response
import okhttp3.ResponseBody
import sbtbiswas.AidenOnTheGo.models.*
import sbtbiswas.AidenOnTheGo.protocol.*
import sbtbiswas.AidenOnTheGo.diagnostics.AidenDiagnosticArea
import sbtbiswas.AidenOnTheGo.diagnostics.AidenDiagnosticCode
import sbtbiswas.AidenOnTheGo.diagnostics.AidenDiagnosticEvent
import sbtbiswas.AidenOnTheGo.diagnostics.AidenDiagnosticOutcome
import sbtbiswas.AidenOnTheGo.diagnostics.AidenDiagnostics
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.security.MessageDigest
import java.security.SecureRandom
import java.security.cert.CertificateException
import java.security.cert.X509Certificate
import java.time.Instant
import java.util.Base64
import java.util.UUID
import java.util.concurrent.TimeUnit
import java.util.zip.GZIPOutputStream
import java.net.URLEncoder
import javax.crypto.Cipher
import javax.crypto.Mac
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec
import javax.net.ssl.SSLContext
import javax.net.ssl.X509TrustManager
import kotlin.coroutines.resume
import okio.BufferedSink
import kotlin.coroutines.resumeWithException

/**
 * A request query value as the Mac reads it back. Macs before contract revision
 * 41 refuse any `%` in a URL, so what they could read stays literal: a space
 * travels as `+`, which every Mac decodes, and the separators ids, dates and
 * cursors use stay as they are. Only a character that can't travel literally
 * (`& + # %`, quotes, accents, emoji) is percent-encoded, which revision 41
 * Macs accept.
 */
object AidenHostQuery {
    private val literalEscapes = Regex("%(3A|40|2F|24|2C|3B|3D|21|28|29|7E)", RegexOption.IGNORE_CASE)

    fun value(raw: String): String =
        URLEncoder.encode(raw, Charsets.UTF_8.name())
            .replace(literalEscapes) { match -> match.value.substring(1).toInt(16).toChar().toString() }
}

data class AidenPreferredChatSummaryPage(
    val summaries: List<AidenChatSummary>,
    val nextCursor: String?,
    val usedLegacyEndpoint: Boolean
)

class AidenRemoteClient(
    val endpoint: String,
    val credential: String?,
    val customOkHttpClient: OkHttpClient? = null
) : AidenSpendingTransport, AidenBackgroundJobTransport {
    constructor(
        installation: AidenInstallation,
        credential: String,
        customOkHttpClient: OkHttpClient? = null
    ) : this(
        endpoint = installation.endpoint.trimEnd('/'),
        credential = credential,
        customOkHttpClient = customOkHttpClient ?: createOkHttpClient(
            serverSpkiSha256 = installation.serverSpkiSha256,
            trust = installation.pairingTrust,
            endpoint = installation.endpoint
        )
    )

    private data class ConditionalResponse(val etag: String, val bytes: ByteArray)
    private val conditionalResponses = linkedMapOf<String, ConditionalResponse>()
    @Volatile private var speechRequestGzipSupported = false
    @Volatile private var workspaceFileByPathUnsupported = false

    private val json = Json {
        ignoreUnknownKeys = true
        encodeDefaults = true
        explicitNulls = false
    }

    private inline fun <reified T> decode(bytes: ByteArray): T =
        json.decodeFromString(String(bytes, Charsets.UTF_8))

    /** Strict contract decode for new wire shapes: unknown fields or malformed JSON become InvalidResponse. */
    private inline fun <T> strictContractDecode(parse: () -> T): T = try {
        parse()
    } catch (error: AidenRemoteClientException) {
        throw error
    } catch (_: Exception) {
        throw AidenRemoteClientException.InvalidResponse()
    }

    private val httpClient: OkHttpClient = customOkHttpClient ?: createOkHttpClient(
        serverSpkiSha256 = "",
        trust = null,
        endpoint = endpoint
    )

    companion object {
        /** Booting a simulator can take tens of seconds. */
        const val SIMULATOR_OPEN_TIMEOUT_SECONDS = 120L
        const val SIMULATOR_HELPER_PATH = "/simulators/hub/vendor/serve-sim/helper"
        /** The Mac's route grammar for revision-61 change, proposal and lesson ids. */
        private val BOT_UX_ITEM_ID = Regex("^[A-Za-z0-9._:-]{1,160}$")
        /** The Mac's route grammar for scheduled task ids. */
        private val SCHEDULED_TASK_ID = Regex("^[A-Za-z0-9._:-]{1,160}$")

        // Null optional pairing fields must be omitted. Older Macs reject the
        // additive keys (and even explicit nulls) as an unknown payload shape.
        private val jsonParser = Json {
            ignoreUnknownKeys = true
            encodeDefaults = true
            explicitNulls = false
        }
        private val strictJsonParser = Json {
            ignoreUnknownKeys = false
            encodeDefaults = true
            explicitNulls = true
        }
        /** A pairing payload carries exactly the keys a desktop writes, as iOS requires. */
        private val pairingPayloadParser = Json {
            ignoreUnknownKeys = false
            explicitNulls = false
        }

        /**
         * Reads a scanned or pasted pairing payload, or the one a setup code decrypts. Unknown or
         * duplicate keys and a missing `kind` fail; the caller still validates the values.
         */
        fun decodePairingPayload(text: String): AidenPairingPayload {
            AidenRawJsonDuplicateKeyScanner.validate(text)
            return pairingPayloadParser.decodeFromString<AidenPairingPayload>(text)
        }

        /**
         * The client for a paired desktop. The leaf must carry the pinned SPKI, chain to the pinned
         * private CA (or the system roots), and name [endpoint]'s host; OkHttp's default hostname
         * verification checks every request's host as well. Redirects are never followed: the
         * desktop never sends one, and following one would carry the credential elsewhere.
         */
        fun createOkHttpClient(
            serverSpkiSha256: String,
            trust: AidenPairingTrust?,
            endpoint: String
        ): OkHttpClient {
            val builder = OkHttpClient.Builder()
                .connectTimeout(15, TimeUnit.SECONDS)
                .readTimeout(60, TimeUnit.SECONDS)
                .writeTimeout(30, TimeUnit.SECONDS)
                .followRedirects(false)
                .followSslRedirects(false)

            val trustManager = pairedServerTrustManager(serverSpkiSha256, trust, endpoint)
            val sslContext = SSLContext.getInstance("TLS")
            sslContext.init(null, arrayOf(trustManager), SecureRandom())
            builder.sslSocketFactory(sslContext.socketFactory, trustManager)
            return builder.build()
        }

        /**
         * The paired-client trust manager: pinned SPKI, pinned CA or system roots, and host check.
         * Client certificates are refused because the app never authenticates with one. Internal so
         * the fail-closed client-certificate branch is covered directly by JVM tests.
         *
         * Android Lint flags custom X509TrustManager objects unless it can see the verification
         * itself; this one delegates to [AidenServerTrust.evaluate] for pinned SPKI and CA/system
         * roots, so the suppression is scoped to this factory.
         */
        @android.annotation.SuppressLint("CustomX509TrustManager")
        internal fun pairedServerTrustManager(
            serverSpkiSha256: String,
            trust: AidenPairingTrust?,
            endpoint: String
        ): X509TrustManager {
            val expectedHost = endpoint.toHttpUrlOrNull()?.host
            val trustPolicy = if (trust?.mode == "private-ca" && !trust.caCertificateDerBase64.isNullOrEmpty()) {
                val caBytes = Base64.getDecoder().decode(trust.caCertificateDerBase64)
                AidenServerTrustPolicy.PrivateCA(caBytes)
            } else {
                AidenServerTrustPolicy.System
            }
            return object : X509TrustManager {
                override fun checkClientTrusted(chain: Array<out X509Certificate>?, authType: String?) {
                    throw CertificateException("Client certificates are not used")
                }
                override fun checkServerTrusted(chain: Array<out X509Certificate>?, authType: String?) {
                    if (chain.isNullOrEmpty()) throw CertificateException("Empty certificate chain")
                    if (expectedHost.isNullOrEmpty()) throw CertificateException("The paired address has no host")
                    try {
                        @Suppress("UNCHECKED_CAST")
                        AidenServerTrust.evaluate(
                            chain = chain as Array<X509Certificate>,
                            expectedHost = expectedHost,
                            expectedFingerprint = serverSpkiSha256,
                            policy = trustPolicy
                        )
                    } catch (error: CertificateException) {
                        throw error
                    } catch (error: Exception) {
                        // A trust manager reports refusal as a CertificateException, which the TLS
                        // stack turns into an SSLHandshakeException.
                        throw CertificateException(error.message, error)
                    }
                }
                override fun getAcceptedIssuers(): Array<X509Certificate> = arrayOf()
            }
        }

        /**
         * The client for `POST /pairing/manual-bootstrap` only. A setup code carries no pin, and a
         * LAN desktop presents a private CA the phone doesn't know yet, so this session accepts the
         * certificate without judging it, as iOS's `AidenSealedBootstrapSessionDelegate` does. Its
         * answer is trusted only once the AES-GCM envelope opens with the code, and the decrypted
         * payload then supplies the pin and CA every later request is held to. The session talks to
         * the typed host and port alone, follows no redirect, keeps no cookie, and never reuses a
         * connection for anything else.
         */
        internal fun createSealedBootstrapClient(endpoint: String): OkHttpClient {
            val url = endpoint.toHttpUrlOrNull()
            if (url == null || !url.isHttps) throw AidenRemoteClientException.InvalidEndpoint
            val expectedHost = url.host
            val expectedPort = url.port

            @android.annotation.SuppressLint("CustomX509TrustManager", "TrustAllX509TrustManager")
            val trustManager = object : X509TrustManager {
                override fun checkClientTrusted(chain: Array<out X509Certificate>?, authType: String?) {
                    throw CertificateException("Client certificates are not used")
                }
                // Deliberately unevaluated: nothing this session receives is trusted until the
                // sealed envelope authenticates under the setup code (see the KDoc above).
                override fun checkServerTrusted(chain: Array<out X509Certificate>?, authType: String?) {
                    if (chain.isNullOrEmpty()) throw CertificateException("Empty certificate chain")
                }
                override fun getAcceptedIssuers(): Array<X509Certificate> = arrayOf()
            }
            val sslContext = SSLContext.getInstance("TLS")
            sslContext.init(null, arrayOf(trustManager), SecureRandom())

            return OkHttpClient.Builder()
                .connectTimeout(30, TimeUnit.SECONDS)
                .readTimeout(30, TimeUnit.SECONDS)
                .sslSocketFactory(sslContext.socketFactory, trustManager)
                .hostnameVerifier { hostname, _ -> hostname.equals(expectedHost, ignoreCase = true) }
                .followRedirects(false)
                .followSslRedirects(false)
                .retryOnConnectionFailure(false)
                .cookieJar(CookieJar.NO_COOKIES)
                // Keep one idle slot while ResponseBody.bytes() reads the trailing HTTP/2
                // END_STREAM frame; manualPairingPayload evicts this dedicated pool in finally.
                .connectionPool(ConnectionPool(1, 1, TimeUnit.SECONDS))
                .addNetworkInterceptor { chain ->
                    val requested = chain.request().url
                    if (!requested.isHttps || !requested.host.equals(expectedHost, ignoreCase = true) || requested.port != expectedPort) {
                        throw IOException("The setup-code request left the typed desktop address.")
                    }
                    chain.proceed(chain.request())
                }
                .build()
        }

        fun normalizeManualPairingCode(value: String): String {
            for (ch in value) {
                if (!((ch.code in 48..57) || (ch.code in 65..90) || (ch.code in 97..122) || ch == ' ' || ch == '-')) {
                    throw AidenManualPairingException.InvalidCode
                }
            }
            val normalized = value.replace("-", "").replace(" ", "").uppercase(java.util.Locale.US)
            val alphabet = "0123456789ABCDEFGHJKMNPQRSTVWXYZ".toSet()
            if (normalized.length != 20 || !normalized.all { alphabet.contains(it) }) {
                throw AidenManualPairingException.InvalidCode
            }
            return normalized
        }

        suspend fun pair(
            payload: AidenPairingPayload,
            deviceName: String,
            deviceType: AidenDeviceType,
            clientVersion: String = "0.1.0",
            acceptsBotCapabilities: Boolean = true,
            acceptsProgressCapabilities: Boolean? = null,
            customOkHttpClient: OkHttpClient? = null
        ): AidenPairingExchange = withContext(Dispatchers.IO) {
            val bootstrap = payload.validated().bootstrap

            val client = customOkHttpClient ?: createOkHttpClient(bootstrap.serverSpkiSha256, payload.trust, bootstrap.endpoint)
            val pairUrl = "${bootstrap.endpoint.trimEnd('/')}/pairing/exchange"

            val requestObj = PairingExchangeRequest(
                secret = bootstrap.secret,
                deviceName = deviceName,
                deviceType = deviceType.wireValue,
                clientVersion = clientVersion,
                acceptsDisplayName = true,
                acceptsBotCapabilities = acceptsBotCapabilities,
                acceptsProgressCapabilities = acceptsProgressCapabilities
            )
            val bodyJson = jsonParser.encodeToString(requestObj)

            val request = Request.Builder()
                .url(pairUrl)
                .addHeader("Aiden-Protocol-Version", "1")
                .addHeader("Accept", "application/json")
                .post(bodyJson.toRequestBody("application/json".toMediaType()))
                .build()

            val response = client.newCall(request).await()
            val responseBytes = response.body?.bytes() ?: throw AidenRemoteClientException.InvalidResponse()

            if (!response.isSuccessful) {
                val error = parseError(response.code, responseBytes)
                if (response.code == 400 && error.isDecodedEnvelope && error.body.code == AidenRemoteErrorCode.INVALID_REQUEST) {
                    // Retry with the frozen four-field shape (never dropping the Android
                    // identity). A host that predates Android pairing still refuses it.
                    val legacyRequestObj = PairingExchangeRequest(
                        secret = bootstrap.secret,
                        deviceName = deviceName,
                        deviceType = deviceType.wireValue,
                        clientVersion = clientVersion,
                        acceptsDisplayName = null,
                        acceptsBotCapabilities = null,
                        acceptsProgressCapabilities = null
                    )
                    val legacyBodyJson = jsonParser.encodeToString(legacyRequestObj)
                    val retryRequest = Request.Builder()
                        .url(pairUrl)
                        .addHeader("Aiden-Protocol-Version", "1")
                        .addHeader("Accept", "application/json")
                        .post(legacyBodyJson.toRequestBody("application/json".toMediaType()))
                        .build()
                    val retryResponse = client.newCall(retryRequest).await()
                    val retryBytes = retryResponse.body?.bytes() ?: throw AidenRemoteClientException.InvalidResponse()
                    if (!retryResponse.isSuccessful) {
                        val retryError = parseError(retryResponse.code, retryBytes)
                        if ((deviceType == AidenDeviceType.ANDROID_PHONE || deviceType == AidenDeviceType.ANDROID_TABLET) &&
                            retryResponse.code == 400 &&
                            retryError.isDecodedEnvelope &&
                            retryError.body.code == AidenRemoteErrorCode.INVALID_REQUEST
                        ) {
                            throw AidenPairingBootstrapException.AndroidPairingUnsupported
                        }
                        throw retryError
                    }
                    AidenRawJsonDuplicateKeyScanner.validate(retryBytes)
                    return@withContext jsonParser.decodeFromString<AidenPairingExchange>(String(retryBytes, Charsets.UTF_8))
                        .validatedAgainst(bootstrap)
                }
                throw error
            }

            AidenRawJsonDuplicateKeyScanner.validate(responseBytes)
            jsonParser.decodeFromString<AidenPairingExchange>(String(responseBytes, Charsets.UTF_8))
                .validatedAgainst(bootstrap)
        }

        suspend fun pair(
            manualCode: String,
            endpoint: String,
            deviceName: String,
            deviceType: AidenDeviceType,
            clientVersion: String = "0.1.0",
            acceptsBotCapabilities: Boolean = true,
            acceptsProgressCapabilities: Boolean? = null,
            customOkHttpClient: OkHttpClient? = null
        ): PairResult = withContext(Dispatchers.IO) {
            val payload = manualPairingPayload(manualCode, endpoint, customOkHttpClient)
            val exchange = pair(
                payload = payload,
                deviceName = deviceName,
                deviceType = deviceType,
                clientVersion = clientVersion,
                acceptsBotCapabilities = acceptsBotCapabilities,
                acceptsProgressCapabilities = acceptsProgressCapabilities,
                customOkHttpClient = customOkHttpClient
            )
            PairResult(payload, exchange)
        }

        suspend fun manualPairingPayload(
            code: String,
            endpoint: String,
            customOkHttpClient: OkHttpClient? = null,
            now: Instant = Instant.now()
        ): AidenPairingPayload = withContext(Dispatchers.IO) {
            val normalizedCode = normalizeManualPairingCode(code)
            if (!AidenServerTrust.isCanonicalEndpoint(endpoint)) {
                throw AidenRemoteClientException.InvalidEndpoint
            }

            val tempClient = customOkHttpClient ?: createSealedBootstrapClient(endpoint)

            val bootstrapUrl = "${endpoint.trimEnd('/')}/pairing/manual-bootstrap"
            val request = Request.Builder()
                .url(bootstrapUrl)
                .addHeader("Aiden-Protocol-Version", "1")
                .addHeader("Accept", "application/json")
                .post("{}".toRequestBody("application/json".toMediaType()))
                .build()

            val responseBytes = try {
                tempClient.newCall(request).await().use { response ->
                    val bytes = response.body?.bytes() ?: throw AidenManualPairingException.InvalidBootstrap
                    if (!response.isSuccessful) {
                        throw AidenManualPairingException.InvalidBootstrap
                    }
                    bytes
                }
            } finally {
                if (customOkHttpClient == null) {
                    tempClient.connectionPool.evictAll()
                    tempClient.dispatcher.executorService.shutdown()
                }
            }

            AidenRawJsonDuplicateKeyScanner.validate(responseBytes)
            val sealedText = String(responseBytes, Charsets.UTF_8)
            val sealed = jsonParser.decodeFromString<AidenManualPairingBootstrap>(sealedText)
            // The AAD binds the expiry exactly as the desktop wrote it, as iOS reads it.
            val rawExpiresAt = ((jsonParser.parseToJsonElement(sealedText) as? JsonObject)?.get("expiresAt") as? JsonPrimitive)
                ?.takeIf { it.isString }?.content ?: throw AidenManualPairingException.InvalidBootstrap

            if (sealed.kind != "aiden-manual-pairing-v1" ||
                sealed.protocolVersion != AidenRemoteProtocol.VERSION ||
                !sealed.sessionId.matches(Regex("^pairing_[A-Za-z0-9_-]{32}$")) ||
                sealed.expiresAt.isBefore(now) ||
                sealed.expiresAt.toEpochMilli() - now.toEpochMilli() > 5 * 60 * 1000
            ) {
                throw AidenManualPairingException.InvalidBootstrap
            }

            val decryptedJson = decryptManualPairing(normalizedCode, sealed, rawExpiresAt)
            val payload = decodePairingPayload(decryptedJson)

            if (payload.bootstrap.endpoint.trimEnd('/') != endpoint.trimEnd('/') ||
                payload.bootstrap.expiresAt != sealed.expiresAt
            ) {
                throw AidenManualPairingException.EndpointMismatch
            }

            payload.validated(now)
        }

        private fun decryptManualPairing(normalizedCode: String, bootstrap: AidenManualPairingBootstrap, rawExpiresAt: String): String {
            try {
                val ikm = normalizedCode.toByteArray(Charsets.US_ASCII)
                val salt = Base64.getUrlDecoder().decode(bootstrap.salt)
                val nonce = Base64.getUrlDecoder().decode(bootstrap.nonce)
                val ciphertext = Base64.getUrlDecoder().decode(bootstrap.ciphertext)
                val tag = Base64.getUrlDecoder().decode(bootstrap.tag)

                // HKDF-Extract: PRK = HMAC-SHA256(salt, ikm)
                val mac = Mac.getInstance("HmacSHA256")
                mac.init(SecretKeySpec(salt, "HmacSHA256"))
                val prk = mac.doFinal(ikm)

                // HKDF-Expand: key = HMAC-SHA256(prk, info || 0x01)
                val info = "aiden-manual-pairing-v1\n${bootstrap.sessionId}".toByteArray(Charsets.UTF_8)
                mac.init(SecretKeySpec(prk, "HmacSHA256"))
                mac.update(info)
                mac.update(0x01.toByte())
                val keyBytes = mac.doFinal()

                // AES-GCM-256 AAD
                val aad = "aiden-manual-pairing-v1\n${bootstrap.sessionId}\n$rawExpiresAt".toByteArray(Charsets.UTF_8)

                val cipher = Cipher.getInstance("AES/GCM/NoPadding")
                val combined = ByteArray(ciphertext.size + tag.size)
                System.arraycopy(ciphertext, 0, combined, 0, ciphertext.size)
                System.arraycopy(tag, 0, combined, ciphertext.size, tag.size)

                cipher.init(Cipher.DECRYPT_MODE, SecretKeySpec(keyBytes, "AES"), GCMParameterSpec(128, nonce))
                cipher.updateAAD(aad)
                val decrypted = cipher.doFinal(combined)
                return String(decrypted, Charsets.UTF_8)
            } catch (_: Exception) {
                throw AidenManualPairingException.DecryptionFailed
            }
        }

        fun parseError(
            statusCode: Int,
            bytes: ByteArray,
            retryAfterHeaderSeconds: Int? = null
        ): AidenRemoteClientException.Server {
            return try {
                AidenRawJsonDuplicateKeyScanner.validate(bytes)
                val envelope = jsonParser.decodeFromString<AidenRemoteErrorEnvelope>(String(bytes, Charsets.UTF_8))
                AidenRemoteClientException.Server(
                    statusCode = statusCode,
                    body = envelope.error,
                    retryAfterHeaderSeconds = retryAfterHeaderSeconds,
                    isDecodedEnvelope = true
                )
            } catch (_: Exception) {
                AidenRemoteClientException.Server(
                    statusCode = statusCode,
                    body = AidenRemoteErrorEnvelope.Body(
                        code = AidenRemoteErrorCode.INTERNAL_ERROR,
                        message = "Aiden Agent returned HTTP status $statusCode.",
                        requestId = "",
                        retryable = false
                    ),
                    retryAfterHeaderSeconds = retryAfterHeaderSeconds,
                    isDecodedEnvelope = false
                )
            }
        }
    }

    data class PairResult(val payload: AidenPairingPayload, val exchange: AidenPairingExchange)

    private suspend fun <T> executeRequest(
        path: String,
        method: String = "GET",
        bodyJson: String? = null,
        bodyBytes: ByteArray? = null,
        idempotencyKey: UUID? = null,
        ifMatchRevision: String? = null,
        headers: Map<String, String> = emptyMap(),
        authenticated: Boolean = true,
        acceptHeader: String = "application/json",
        acceptedStatus: Set<Int> = setOf(200),
        botScope: AidenBotPrivateResponseScope? = null,
        requestTimeoutSeconds: Long? = null,
        maximumResponseBytes: Int? = null,
        retryConnectionFailure: Boolean = true,
        customBody: RequestBody? = null,
        deserializer: (ByteArray) -> T
    ): T = try {
        withContext(Dispatchers.IO) {
        val url = if (path.startsWith("http")) path else "$endpoint$path"
        val cacheable = method.uppercase() == "GET" && authenticated && acceptHeader.contains("json")
        val cached = synchronized(conditionalResponses) { if (cacheable) conditionalResponses[url] else null }
        val requestBuilder = Request.Builder()
            .url(url)
            .addHeader("Aiden-Protocol-Version", "1")
            .addHeader("Accept", acceptHeader)

        if (authenticated) {
            if (credential.isNullOrEmpty()) {
                AidenDiagnostics.record(AidenDiagnosticArea.AUTHENTICATION, AidenDiagnosticEvent.REQUEST_FAILED, AidenDiagnosticOutcome.FAILED, AidenDiagnosticCode.UNAUTHORIZED)
                throw AidenRemoteClientException.MissingCredential
            }
            requestBuilder.addHeader("Authorization", "Bearer $credential")
        }

        if (idempotencyKey != null) {
            requestBuilder.addHeader("Idempotency-Key", idempotencyKey.toString().lowercase())
        }
        if (ifMatchRevision != null) {
            requestBuilder.addHeader("If-Match", ifMatchRevision)
        }
        for ((k, v) in headers) {
            requestBuilder.addHeader(k, v)
        }

        cached?.let { requestBuilder.header("If-None-Match", it.etag) }
        val requestBody = customBody
            ?: bodyBytes?.toRequestBody("application/json".toMediaType())
            ?: bodyJson?.toRequestBody("application/json".toMediaType())
        when (method.uppercase()) {
            "GET" -> requestBuilder.get()
            "POST" -> requestBuilder.post(requestBody ?: ByteArray(0).toRequestBody("application/json".toMediaType()))
            "PUT" -> requestBuilder.put(requestBody ?: ByteArray(0).toRequestBody("application/json".toMediaType()))
            "PATCH" -> requestBuilder.patch(requestBody ?: ByteArray(0).toRequestBody("application/json".toMediaType()))
            "DELETE" -> if (requestBody != null) requestBuilder.delete(requestBody) else requestBuilder.delete()
        }

        val callClient = if (requestTimeoutSeconds != null || !retryConnectionFailure) {
            httpClient.newBuilder().apply {
                if (requestTimeoutSeconds != null) {
                    readTimeout(requestTimeoutSeconds, TimeUnit.SECONDS)
                    callTimeout(requestTimeoutSeconds, TimeUnit.SECONDS)
                }
                if (!retryConnectionFailure) retryOnConnectionFailure(false)
            }.build()
        } else httpClient
        val response = try {
            callClient.newCall(requestBuilder.build()).awaitBody(maximumResponseBytes)
        } catch (error: CancellationException) {
            throw error
        } catch (_: ResponseBodyLimitExceededException) {
            AidenDiagnostics.record(AidenDiagnosticArea.CONTRACT, AidenDiagnosticEvent.CONTRACT_REJECTED, AidenDiagnosticOutcome.FAILED, AidenDiagnosticCode.INVALID_RESPONSE)
            throw AidenRemoteContractException.PayloadTooLarge
        } catch (error: Exception) {
            AidenDiagnostics.record(AidenDiagnosticArea.CONNECTION, AidenDiagnosticEvent.REQUEST_FAILED, AidenDiagnosticOutcome.FAILED, AidenDiagnosticCode.NETWORK)
            throw error
        }

        val unchanged = response.code == 304 && cached != null
        val bytes = if (unchanged) cached.bytes else response.bytes
        if (maximumResponseBytes != null && bytes.size > maximumResponseBytes) throw AidenRemoteContractException.PayloadTooLarge

        if (!unchanged && !acceptedStatus.contains(response.code)) {
            val error = parseError(response.code, bytes, AidenRetryAfter.parseHeader(response.retryAfter))
            AidenDiagnostics.record(
                if (response.code == 401 || response.code == 403) AidenDiagnosticArea.AUTHENTICATION else AidenDiagnosticArea.CONNECTION,
                AidenDiagnosticEvent.REQUEST_FAILED,
                AidenDiagnosticOutcome.FAILED,
                if (response.code == 401 || response.code == 403) AidenDiagnosticCode.UNAUTHORIZED else AidenDiagnosticCode.NETWORK
            )
            throw error
        }

        try {
            if (bytes.isNotEmpty() && acceptHeader.contains("json")) {
                AidenRawJsonDuplicateKeyScanner.validate(bytes)
                if (botScope != null) {
                    AidenBotPrivateResponseValidator.validate(bytes, botScope)
                }
            }
            val decoded = deserializer(bytes)
            if (cacheable && !unchanged) synchronized(conditionalResponses) {
                conditionalResponses.remove(url)
                val etag = response.etag
                if (etag != null && etag.length <= 256 && bytes.size <= 1_048_576) {
                    if (conditionalResponses.size >= 32 || conditionalResponses.values.sumOf { it.bytes.size } + bytes.size > 4_194_304) {
                        conditionalResponses.clear()
                    }
                    conditionalResponses[url] = ConditionalResponse(etag, bytes)
                }
            }
            decoded
        } catch (error: Exception) {
            AidenDiagnostics.record(AidenDiagnosticArea.CONTRACT, AidenDiagnosticEvent.CONTRACT_REJECTED, AidenDiagnosticOutcome.FAILED, AidenDiagnosticCode.INVALID_RESPONSE)
            throw error
        }
        }
    } catch (error: CancellationException) {
        AidenDiagnostics.record(AidenDiagnosticArea.CONNECTION, AidenDiagnosticEvent.REQUEST_FAILED, AidenDiagnosticOutcome.CANCELLED, AidenDiagnosticCode.NETWORK)
        throw error
    }

    // --- Server & Identity ---
    suspend fun server(): AidenServer = executeRequest("/server") { bytes ->
        val s = json.decodeFromString<AidenServer>(String(bytes, Charsets.UTF_8))
        if (s.protocolVersion != AidenRemoteProtocol.VERSION) {
            throw AidenRemoteContractException.InvalidProtocolVersion
        }
        speechRequestGzipSupported = s.features.contains(AidenRemoteProtocol.SPEECH_REQUEST_GZIP_FEATURE)
        s
    }

    /**
     * Opt an already paired device into the additive chat progress grants.
     * The Mac returns the complete capability list, so callers replace their
     * local grant projection instead of merging an untrusted response.
     */
    suspend fun updateDeviceCapabilities(
        accepts: List<AidenRemoteCapability>
    ): List<AidenRemoteCapability> {
        val allowed = AidenRemoteCapability.NEGOTIABLE.toSet()
        if (accepts.isEmpty() || accepts.toSet().size != accepts.size || accepts.any { it !in allowed }) {
            throw AidenRemoteClientException.InvalidResponse("Invalid progress capability request.")
        }
        return executeRequest(
            "/device/capabilities",
            method = "POST",
            bodyJson = json.encodeToString(DeviceCapabilitiesUpdateRequest(accepts)),
            botScope = null,
            maximumResponseBytes = AidenRemoteProtocol.MAX_JSON_BODY_BYTES
        ) { bytes ->
            val response = strictJsonParser.decodeFromString<DeviceCapabilitiesUpdateResponse>(String(bytes, Charsets.UTF_8))
            if (response.capabilities.size > AidenRemoteCapability.PHONE_KNOWN.size ||
                response.capabilities.toSet().size != response.capabilities.size ||
                response.capabilities.any { capability ->
                    AidenRemoteCapability.PHONE_KNOWN.none { it == capability }
                } ||
                (response.capabilities.contains(AidenRemoteCapability.BOT_WRITE) &&
                    !response.capabilities.contains(AidenRemoteCapability.BOT_READ)) ||
                !response.capabilities.containsAll(accepts)
            ) {
                throw AidenRemoteContractException.InvalidJson("Invalid device capabilities response")
            }
            response.capabilities
        }
    }

    // --- Workspaces ---
    suspend fun workspaces(): List<AidenWorkspace> = executeRequest("/workspaces") { bytes ->
        val resp = json.decodeFromString<WorkspaceListResponse>(String(bytes, Charsets.UTF_8))
        resp.workspaces
    }

    suspend fun workspace(id: String): AidenWorkspace = executeRequest("/workspaces/$id") { bytes -> decode(bytes) }

    suspend fun createWorkspace(
        create: AidenWorkspaceCreate,
        idempotencyKey: UUID = UUID.randomUUID()
    ): AidenWorkspace = executeRequest(
        "/workspaces",
        method = "POST",
        bodyJson = json.encodeToString(create),
        idempotencyKey = idempotencyKey,
        acceptedStatus = setOf(201)
    ) { bytes -> decode(bytes) }

    suspend fun updateWorkspace(
        id: String,
        revision: String,
        patch: AidenWorkspacePatch
    ): AidenWorkspace = executeRequest(
        "/workspaces/$id",
        method = "PATCH",
        ifMatchRevision = revision,
        bodyJson = json.encodeToString(patch)
    ) { bytes -> decode(bytes) }

    suspend fun appControls(chatId: String, panelId: String): AidenAppControlSnapshot = executeRequest("/chats/$chatId/controls/$panelId") { bytes ->
        json.decodeFromString<AidenAppControlSnapshot>(String(bytes, Charsets.UTF_8)).also { require(it.isWireSafe) { "Invalid controls response" } }
    }
    suspend fun applyAppControl(chatId: String, panelId: String, operation: AidenAppControlOperation): AidenAppControlReceipt {
        require(operation.isWireSafe)
        return executeRequest("/chats/$chatId/controls/$panelId", method = "POST", bodyJson = json.encodeToString(operation)) { bytes ->
            json.decodeFromString<AidenAppControlReceipt>(String(bytes, Charsets.UTF_8)).also {
                require(it.isWireSafe && it.operationId == operation.operationId && it.control == operation.control && it.value == operation.value) { "Invalid control receipt" }
            }
        }
    }

    suspend fun appProposal(chatId: String, proposalId: String): AidenAppProposalView {
        AidenBotWire.validateIdentifier(chatId, "chatId", AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH)
        if (!Regex("^[A-Za-z0-9_-]{1,128}$").matches(proposalId)) throw AidenRemoteClientException.InvalidResponse()
        return executeRequest("/chats/$chatId/proposals/$proposalId") { bytes ->
            json.decodeFromString<AidenAppProposalView>(String(bytes, Charsets.UTF_8)).also {
                require(it.isWireSafe && it.id == proposalId && it.chatId == chatId) { "Invalid proposal response" }
            }
        }
    }

    suspend fun respondAppProposal(
        chatId: String,
        proposalId: String,
        decision: AidenAppProposalDecision
    ): AidenAppProposalView {
        AidenBotWire.validateIdentifier(chatId, "chatId", AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH)
        if (!Regex("^[A-Za-z0-9_-]{1,128}$").matches(proposalId)) throw AidenRemoteClientException.InvalidResponse()
        require(decision.isWireSafe)
        return executeRequest(
            "/chats/$chatId/proposals/$proposalId",
            method = "POST",
            bodyJson = json.encodeToString(decision),
            retryConnectionFailure = false
        ) { bytes ->
            json.decodeFromString<AidenAppProposalView>(String(bytes, Charsets.UTF_8)).also {
                require(it.isWireSafe && it.id == proposalId && it.chatId == chatId) { "Invalid proposal response" }
            }
        }
    }

    suspend fun createProvider(input: AidenProviderCreation, idempotencyKey: UUID): AidenProviderCreationReceipt =
        executeRequest("/providers", method = "POST", idempotencyKey = idempotencyKey,
            acceptedStatus = setOf(201), bodyJson = json.encodeToString(input)) { bytes -> decode(bytes) }

    /** Revision 47: the chat's or Bot's spending limit, or `spending: null` without one. */
    override suspend fun spending(owner: AidenSpendingOwner): AidenSpendingStatus =
        executeRequest(spendingPath(owner)) { bytes -> decodeSpending(bytes) }

    /** Revision 49 (`chat:jobs`): what the agent left running for the chat on the Mac. */
    override suspend fun backgroundJobs(chatId: String): AidenBackgroundJobs {
        AidenBotWire.validateIdentifier(chatId, "chatId", AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH)
        return executeRequest("/chats/$chatId/jobs") { bytes -> AidenBackgroundJobs.decode(String(bytes, Charsets.UTF_8)) }
    }

    /** Stops a job and everything it started; returns the chat's list once it has ended. */
    override suspend fun stopBackgroundJob(chatId: String, jobId: String): AidenBackgroundJobs {
        AidenBotWire.validateIdentifier(chatId, "chatId", AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH)
        if (!AidenBackgroundJob.ID.matches(jobId)) throw AidenRemoteClientException.InvalidResponse()
        return executeRequest(
            "/chats/$chatId/jobs/$jobId/stop",
            method = "POST",
            bodyJson = "{}",
            retryConnectionFailure = false
        ) { bytes -> AidenBackgroundJobs.decode(String(bytes, Charsets.UTF_8)) }
    }

    /** Adds the limit once more; the revision makes a repeated tap a `revision_conflict`. */
    override suspend fun allowMoreSpending(owner: AidenSpendingOwner, revision: String): AidenSpendingStatus {
        if (revision.isEmpty() || revision.length > 128 || revision.any { it.code !in 0x21..0x7e }) {
            throw AidenRemoteClientException.InvalidResponse()
        }
        return executeRequest(
            spendingPath(owner) + "/allow-more",
            method = "POST",
            ifMatchRevision = revision,
            bodyJson = "{}",
            retryConnectionFailure = false
        ) { bytes -> decodeSpending(bytes) }
    }

    private fun spendingPath(owner: AidenSpendingOwner): String = when (owner) {
        is AidenSpendingOwner.Chat -> {
            AidenBotWire.validateIdentifier(owner.chatId, "chatId", AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH)
            "/chats/${owner.chatId}/spending"
        }
        is AidenSpendingOwner.Bot -> {
            AidenBotWire.validateIdentifier(owner.botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
            "/bots/${owner.botId}/spending"
        }
    }

    private fun decodeSpending(bytes: ByteArray): AidenSpendingStatus {
        val text = String(bytes, Charsets.UTF_8)
        val root = json.parseToJsonElement(text) as? kotlinx.serialization.json.JsonObject
        if (root == null || !root.containsKey("spending")) throw AidenRemoteClientException.InvalidResponse()
        val status = json.decodeFromString<AidenSpendingStatus>(text)
        if (status.spending?.isValid == false) throw AidenRemoteClientException.InvalidResponse()
        return status
    }

    suspend fun memorySettings(): AidenMemorySettings =
        executeRequest("/memory/settings") { bytes -> decode(bytes) }

    suspend fun updateMemorySettings(revision: String, enabled: Boolean): AidenMemorySettings =
        executeRequest(
            "/memory/settings",
            method = "PATCH",
            ifMatchRevision = revision,
            bodyJson = json.encodeToString(AidenMemorySettingsMutation(enabled = enabled))
        ) { bytes -> decode(bytes) }

    // --- Revision 71: keep-awake, spend by Bot, workspace artifacts ---

    /** `GET /server/keep-awake` (`schedule:read`). */
    suspend fun keepAwake(): AidenKeepAwakeStatus =
        executeRequest("/server/keep-awake") { bytes ->
            json.decodeFromString(String(bytes, Charsets.UTF_8))
        }

    /** `PATCH /server/keep-awake` (`schedule:write`), guarded by the switch's own [revision]. */
    suspend fun updateKeepAwake(revision: String, enabled: Boolean): AidenKeepAwakeStatus {
        if (revision.isEmpty() || revision.length > AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH) {
            throw AidenRemoteClientException.InvalidResponse()
        }
        return executeRequest(
            "/server/keep-awake",
            method = "PATCH",
            ifMatchRevision = revision,
            bodyJson = json.encodeToString(AidenKeepAwakeMutation(enabled = enabled))
        ) { bytes ->
            json.decodeFromString(String(bytes, Charsets.UTF_8))
        }
    }

    /** `GET /spending/bots?period=current` (`bot:read`): each Bot that spent this period. */
    suspend fun botSpending(): AidenBotSpendingList =
        executeRequest("/spending/bots?period=current") { bytes ->
            val text = String(bytes, Charsets.UTF_8)
            val root = json.parseToJsonElement(text) as? kotlinx.serialization.json.JsonObject
            val rows = root?.get("bots") as? kotlinx.serialization.json.JsonArray
            // `limitUsd` is always sent; `null` means no limit applies.
            if (rows == null || rows.any { (it as? kotlinx.serialization.json.JsonObject)?.containsKey("limitUsd") != true }) {
                throw AidenRemoteClientException.InvalidResponse()
            }
            json.decodeFromString<AidenBotSpendingList>(text)
        }

    /** `GET /workspaces/{workspaceId}/artifacts` (`workspace:read`), newest first. `aiden serve` answers 404. */
    suspend fun workspaceArtifacts(workspaceId: String): AidenWorkspaceArtifactList {
        if (!AidenVisualDocumentRequest.isValidIdentifier(workspaceId)) throw AidenRemoteClientException.InvalidResponse()
        return executeRequest("/workspaces/$workspaceId/artifacts") { bytes ->
            json.decodeFromString(String(bytes, Charsets.UTF_8))
        }
    }

    suspend fun removeWorkspace(id: String, revision: String) =
        executeRequest<Unit>(
            "/workspaces/$id",
            method = "DELETE",
            ifMatchRevision = revision,
            acceptedStatus = setOf(204)
        ) {}

    suspend fun browserRoots(): List<AidenBrowserRoot> = executeRequest("/workspace-browser/roots") { bytes ->
        val resp = json.decodeFromString<BrowserRootListResponse>(String(bytes, Charsets.UTF_8))
        resp.roots
    }

    suspend fun browserChildren(location: String, cursor: String? = null): AidenBrowserPage {
        val query = if (cursor != null) "?location=$location&cursor=$cursor" else "?location=$location"
        return executeRequest("/workspace-browser/children$query") { bytes -> decode(bytes) }
    }

    suspend fun createWorkspaceSelection(location: String): AidenWorkspaceSelection =
        executeRequest(
            "/workspace-browser/selections",
            method = "POST",
            bodyJson = json.encodeToString(BrowserSelectionRequest(location = location)),
            acceptedStatus = setOf(201)
        ) { bytes -> decode(bytes) }

    // --- Chats ---
    suspend fun chats(workspaceId: String? = null): List<AidenChat> {
        val query = if (workspaceId != null) "?workspaceId=$workspaceId" else ""
        return executeRequest(
            "/chats$query",
            botScope = AidenBotPrivateResponseScope.ChatProjection
        ) { bytes ->
            val resp = json.decodeFromString<ChatListResponse>(String(bytes, Charsets.UTF_8))
            resp.chats
        }
    }

    suspend fun chatSummaryPage(
        limit: Int = AidenRemoteProtocol.DEFAULT_CHAT_SUMMARY_PAGE_SIZE,
        cursor: String? = null
    ): AidenChatSummaryPage {
        if (limit !in 1..AidenRemoteProtocol.MAX_CHAT_SUMMARY_PAGE_SIZE ||
            (cursor != null && !AidenRemoteProtocol.CHAT_SUMMARY_CURSOR_PATTERN.matches(cursor))
        ) {
            throw AidenRemoteClientException.InvalidResponse("Invalid chat summary pagination request.")
        }
        val encodedCursor = cursor?.let {
            URLEncoder.encode(it, Charsets.UTF_8.name()).replace("+", "%20")
        }
        val path = buildString {
            append("/chat-summaries?limit=")
            append(limit)
            if (encodedCursor != null) {
                append("&cursor=")
                append(encodedCursor)
            }
        }
        return executeRequest(
            path,
            botScope = AidenBotPrivateResponseScope.ChatSummaryProjection,
            maximumResponseBytes = AidenRemoteProtocol.MAX_JSON_BODY_BYTES
        ) { bytes ->
            val page = json.decodeFromString<AidenChatSummaryPage>(String(bytes, Charsets.UTF_8)).validatedWire()
            if (page.summaries.size > limit) {
                throw AidenRemoteContractException.InvalidJson("Chat Summary page exceeds requested limit")
            }
            page
        }
    }

    suspend fun preferredChatSummaryPage(
        supportsChatSummaries: Boolean,
        limit: Int = AidenRemoteProtocol.DEFAULT_CHAT_SUMMARY_PAGE_SIZE,
        cursor: String? = null
    ): AidenPreferredChatSummaryPage {
        if (!supportsChatSummaries) {
            if (cursor != null) {
                throw AidenRemoteClientException.InvalidResponse("Legacy chat loading does not support cursors.")
            }
            return legacyChatSummaryPage()
        }
        val page = chatSummaryPage(limit, cursor)
        return AidenPreferredChatSummaryPage(
            summaries = page.summaries,
            nextCursor = page.nextCursor,
            usedLegacyEndpoint = false
        )
    }

    private suspend fun legacyChatSummaryPage(): AidenPreferredChatSummaryPage {
        val summaries = AidenChat.regularWorkspaceChats(chats()).map { AidenChatSummary.fromChat(it) }
        return AidenPreferredChatSummaryPage(
            summaries = summaries,
            nextCursor = null,
            usedLegacyEndpoint = true
        )
    }

    suspend fun chat(id: String): AidenChat = executeRequest(
        "/chats/$id",
        botScope = AidenBotPrivateResponseScope.ChatProjection
    ) { bytes ->
        val c = json.decodeFromString<AidenChat>(String(bytes, Charsets.UTF_8))
        if (c.id != id) throw AidenRemoteClientException.InvalidResponse()
        c
    }

    /**
     * One page of a chat's visible messages, oldest first. Without [before]
     * the page ends at the newest message; otherwise it ends just before that
     * message. A [before] the Mac no longer has is `409 revision_conflict`.
     */
    suspend fun messagesWindow(
        chatId: String,
        before: String? = null,
        limit: Int = AidenChatMessagesWindow.DEFAULT_LIMIT
    ): AidenChatMessagesWindow {
        if (limit !in 1..AidenChatMessagesWindow.MAXIMUM_LIMIT) throw AidenRemoteClientException.InvalidResponse()
        val path = buildString {
            append("/chats/").append(chatId).append("/messages?limit=").append(limit)
            if (before != null) {
                append("&before=").append(URLEncoder.encode(before, Charsets.UTF_8.name()).replace("+", "%20"))
            }
        }
        return executeRequest(path, botScope = AidenBotPrivateResponseScope.MessagesWindowProjection) { bytes ->
            val window = json.decodeFromString<AidenChatMessagesWindow>(String(bytes, Charsets.UTF_8))
            if (window.chatId != chatId || window.messages.size > limit ||
                (before != null && window.messages.any { it.id == before })
            ) {
                throw AidenRemoteClientException.InvalidResponse()
            }
            window
        }
    }

    suspend fun chatTasks(id: String): AidenChatTaskProgress = executeRequest(
        "/chats/$id/tasks",
        botScope = AidenBotPrivateResponseScope.ChatProgressProjection,
        maximumResponseBytes = AidenRemoteProtocol.MAX_JSON_BODY_BYTES
    ) { bytes ->
        val progress = AidenChatProgressCodec.decodeTaskProgress(bytes)
        if (progress.chatId != id) throw AidenRemoteClientException.InvalidResponse("Task progress belongs to another chat.")
        progress
    }

    suspend fun chatAgents(id: String, turnId: String? = null): AidenChatAgentRoster {
        val encodedTurnId = turnId?.let {
            if (!it.matches(Regex("^[A-Za-z0-9._:-]{1,128}$"))) {
                throw AidenRemoteClientException.InvalidResponse("Invalid agent roster turn.")
            }
            URLEncoder.encode(it, Charsets.UTF_8.name()).replace("+", "%20")
        }
        val path = buildString {
            append("/chats/")
            append(id)
            append("/agents")
            if (encodedTurnId != null) append("?turnId=").append(encodedTurnId)
        }
        return executeRequest(
            path,
            botScope = AidenBotPrivateResponseScope.ChatProgressProjection,
            maximumResponseBytes = AidenRemoteProtocol.MAX_JSON_BODY_BYTES
        ) { bytes ->
            val roster = AidenChatProgressCodec.decodeAgentRoster(bytes)
            if (roster.chatId != id) throw AidenRemoteClientException.InvalidResponse("Agent roster belongs to another chat.")
            if (turnId != null && roster.turnId != turnId) throw AidenRemoteClientException.InvalidResponse("Agent roster belongs to another turn.")
            roster
        }
    }

    /**
     * Stops one running delegated agent in the chat's current turn and returns
     * the refreshed current-turn roster. Stopping an already-finished agent is
     * an idempotent no-op on the Mac, so no idempotency key is sent. Control
     * writes never auto-retry on a dropped connection.
     */
    suspend fun interruptAgent(chatId: String, agentId: String): AidenChatAgentRoster {
        if (!agentId.matches(Regex("^[A-Za-z0-9._:-]{1,128}$"))) {
            throw AidenRemoteClientException.InvalidResponse("Invalid agent.")
        }
        return executeRequest(
            "/chats/$chatId/agents/$agentId/interrupt",
            method = "POST",
            retryConnectionFailure = false,
            botScope = AidenBotPrivateResponseScope.ChatProgressProjection,
            maximumResponseBytes = AidenRemoteProtocol.MAX_JSON_BODY_BYTES
        ) { bytes ->
            val roster = AidenChatProgressCodec.decodeAgentRoster(bytes)
            if (roster.chatId != chatId) throw AidenRemoteClientException.InvalidResponse("Agent roster belongs to another chat.")
            roster
        }
    }

    /** Revision 73 (`agents:control-v1`): deliver steering guidance to an active delegated agent. */
    suspend fun steerAgent(chatId: String, agentId: String, instruction: String): AidenChatAgentRoster {
        if (!agentId.matches(Regex("^[A-Za-z0-9._:-]{1,128}$")) ||
            instruction.trim().isEmpty() ||
            instruction.length > 8_000 ||
            instruction.contains('\u0000')
        ) {
            throw AidenRemoteClientException.InvalidResponse("Invalid steer request.")
        }
        val payload = buildJsonObject { put("instruction", instruction) }.toString()
        return executeRequest(
            "/chats/$chatId/agents/$agentId/steer",
            method = "POST",
            bodyJson = payload,
            retryConnectionFailure = false,
            botScope = AidenBotPrivateResponseScope.ChatProgressProjection,
            maximumResponseBytes = AidenRemoteProtocol.MAX_JSON_BODY_BYTES
        ) { bytes ->
            val roster = AidenChatProgressCodec.decodeAgentRoster(bytes)
            if (roster.chatId != chatId) throw AidenRemoteClientException.InvalidResponse("Agent roster belongs to another chat.")
            roster
        }
    }

    /** Revision 73 (`agents:control-v1`): re-run a finished delegated agent with freshly resolved authority. */
    suspend fun retryAgent(chatId: String, agentId: String): AidenChatAgentRoster {
        if (!agentId.matches(Regex("^[A-Za-z0-9._:-]{1,128}$"))) {
            throw AidenRemoteClientException.InvalidResponse("Invalid agent.")
        }
        return executeRequest(
            "/chats/$chatId/agents/$agentId/retry",
            method = "POST",
            retryConnectionFailure = false,
            botScope = AidenBotPrivateResponseScope.ChatProgressProjection,
            maximumResponseBytes = AidenRemoteProtocol.MAX_JSON_BODY_BYTES
        ) { bytes ->
            val roster = AidenChatProgressCodec.decodeAgentRoster(bytes)
            if (roster.chatId != chatId) throw AidenRemoteClientException.InvalidResponse("Agent roster belongs to another chat.")
            roster
        }
    }

    /** Revision 73 (`agents:control-v1`): detach an eligible active foreground agent into the background. */
    suspend fun detachAgent(chatId: String, agentId: String): AidenChatAgentRoster {
        if (!agentId.matches(Regex("^[A-Za-z0-9._:-]{1,128}$"))) {
            throw AidenRemoteClientException.InvalidResponse("Invalid agent.")
        }
        return executeRequest(
            "/chats/$chatId/agents/$agentId/detach",
            method = "POST",
            retryConnectionFailure = false,
            botScope = AidenBotPrivateResponseScope.ChatProgressProjection,
            maximumResponseBytes = AidenRemoteProtocol.MAX_JSON_BODY_BYTES
        ) { bytes ->
            val roster = AidenChatProgressCodec.decodeAgentRoster(bytes)
            if (roster.chatId != chatId) throw AidenRemoteClientException.InvalidResponse("Agent roster belongs to another chat.")
            roster
        }
    }

    /** Revision 73 (`agents:control-v1`): discard a terminal agent's retained managed worktree after confirmation. */
    suspend fun discardAgentWorktree(chatId: String, agentId: String, confirmed: Boolean): AidenChatAgentRoster {
        if (!confirmed || !agentId.matches(Regex("^[A-Za-z0-9._:-]{1,128}$"))) {
            throw AidenRemoteClientException.InvalidResponse("Invalid discard-worktree request.")
        }
        val payload = buildJsonObject { put("confirmed", true) }.toString()
        return executeRequest(
            "/chats/$chatId/agents/$agentId/discard-worktree",
            method = "POST",
            bodyJson = payload,
            retryConnectionFailure = false,
            botScope = AidenBotPrivateResponseScope.ChatProgressProjection,
            maximumResponseBytes = AidenRemoteProtocol.MAX_JSON_BODY_BYTES
        ) { bytes ->
            val roster = AidenChatProgressCodec.decodeAgentRoster(bytes)
            if (roster.chatId != chatId) throw AidenRemoteClientException.InvalidResponse("Agent roster belongs to another chat.")
            roster
        }
    }

    /** Revision 74 (`agents:questions-v1`): answer one pending blocking question from a delegated agent. */
    suspend fun answerAgentQuestion(
        chatId: String,
        agentId: String,
        questionId: String,
        reply: String
    ): AidenChatAgentRoster {
        if (!agentId.matches(Regex("^[A-Za-z0-9._:-]{1,128}$")) ||
            !questionId.matches(Regex("^[A-Za-z0-9._:-]{1,128}$")) ||
            reply.trim().isEmpty() ||
            reply.length > 8_000 ||
            reply.contains('\u0000')
        ) {
            throw AidenRemoteClientException.InvalidResponse("Invalid question answer request.")
        }
        val payload = buildJsonObject { put("reply", reply) }.toString()
        return executeRequest(
            "/chats/$chatId/agents/$agentId/questions/$questionId/answer",
            method = "POST",
            bodyJson = payload,
            retryConnectionFailure = false,
            botScope = AidenBotPrivateResponseScope.ChatProgressProjection,
            maximumResponseBytes = AidenRemoteProtocol.MAX_JSON_BODY_BYTES
        ) { bytes ->
            val roster = AidenChatProgressCodec.decodeAgentRoster(bytes)
            if (roster.chatId != chatId) throw AidenRemoteClientException.InvalidResponse("Agent roster belongs to another chat.")
            roster
        }
    }

    suspend fun createChat(
        workspaceId: String,
        providerId: String? = null,
        modelId: String? = null,
        noWorkspace: Boolean = false,
        idempotencyKey: UUID = UUID.randomUUID()
    ): AidenChat = executeRequest(
        "/chats",
        method = "POST",
        bodyJson = json.encodeToString(ChatCreateRequest(workspaceId, providerId, modelId, noWorkspace.takeIf { it })),
        idempotencyKey = idempotencyKey,
        acceptedStatus = setOf(201),
        botScope = AidenBotPrivateResponseScope.ChatProjection
    ) { bytes -> decode(bytes) }

    /** `PATCH /chats/{id}` with `If-Match: [revision]`. */
    suspend fun updateChat(id: String, revision: String, title: String): AidenChat =
        renameChat(id, revision, title)

    /** `PATCH /chats/{chatId}` renaming a chat with an explicit `If-Match` revision. */
    suspend fun renameChat(chatId: String, revision: String, title: String): AidenChat {
        AidenBotWire.validateIdentifier(chatId, "chatId", AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH)
        validateRevisionHeader(revision)
        return executeRequest(
            "/chats/$chatId",
            method = "PATCH",
            ifMatchRevision = revision,
            bodyJson = json.encodeToString(ChatUpdateRequest(title)),
            botScope = AidenBotPrivateResponseScope.ChatProjection
        ) { bytes ->
            val chat = strictContractDecode { strictJsonParser.decodeFromString<AidenChat>(String(bytes, Charsets.UTF_8)) }
            if (chat.id != chatId) throw AidenRemoteClientException.InvalidResponse()
            chat
        }
    }

    suspend fun removeChat(id: String, revision: String) =
        executeRequest<Unit>(
            "/chats/$id",
            method = "DELETE",
            ifMatchRevision = revision,
            acceptedStatus = setOf(204)
        ) {}

    /**
     * Report that the user viewed a chat, clearing its unread marker on every
     * surface. With a message id the marker lands exactly on what was shown.
     */
    suspend fun markInboxRead(row: AidenChatSummary, supportsMessagesWindow: Boolean) {
        row.lastAssistantMessageId?.takeIf(AidenChatForkLineageRow.IDENTIFIER::matches)?.let { markChatRead(row.id, it); return }
        val (tail, transcriptRevision) = if (supportsMessagesWindow) {
            val window = messagesWindow(row.id, limit = 1)
            (window.messages.lastOrNull()?.id ?: throw AidenRemoteClientException.InvalidResponse("Chat has no messages.")) to window.revision
        } else {
            val detail = chat(row.id)
            (detail.messages.lastOrNull()?.id ?: throw AidenRemoteClientException.InvalidResponse("Chat has no messages.")) to detail.revision
        }
        // A window carries the full-chat revision, distinct from a summary revision.
        if (supportsMessagesWindow || transcriptRevision != row.revision) {
            var cursor: String? = null
            val seen = mutableSetOf<String>()
            while (true) {
                val page = chatSummaryPage(cursor = cursor)
                val current = page.summaries.firstOrNull { it.id == row.id }
                if (current != null) {
                    if (current.revision != row.revision) throw AidenRemoteClientException.InvalidResponse("Chat has changed.")
                    break
                }
                if (seen.size >= 99) throw AidenRemoteClientException.InvalidResponse("Chat list exceeded its limit.")
                cursor = page.nextCursor?.takeIf(seen::add) ?: throw AidenRemoteClientException.InvalidResponse("Chat is no longer listed.")
            }
        }
        markChatRead(row.id, tail)
    }

    suspend fun markChatRead(id: String, throughMessageId: String? = null) =
        executeRequest<Unit>(
            "/chats/$id/read",
            method = "POST",
            bodyJson = json.encodeToString(ChatReadRequest(throughMessageId)),
            acceptedStatus = setOf(204)
        ) {}

    /**
     * Pin, mark done or snooze a chat for every surface paired to the host
     * (`chat-triage-v1`, needs `chat:write`). [ifRevision] is the triage
     * revision the row last showed (0 for none); a stale one is a 409
     * `revision_conflict` and nothing changes.
     */
    suspend fun setChatTriage(
        id: String,
        change: AidenChatTriageChange,
        ifRevision: Int?,
        idempotencyKey: UUID = UUID.randomUUID()
    ): AidenChatTriageResult = executeRequest(
        "/chats/$id/triage",
        method = "POST",
        idempotencyKey = idempotencyKey,
        bodyJson = chatTriageRequestBody(change, ifRevision).toString()
    ) { bytes ->
        val result = json.decodeFromString<ChatTriageResponse>(String(bytes, Charsets.UTF_8))
        if (result.chatId != id || result.revision < 1) {
            throw AidenRemoteContractException.InvalidJson("Invalid chat triage response")
        }
        AidenChatTriageResult(
            chatId = result.chatId,
            revision = result.revision,
            updatedAt = result.updatedAt,
            pinnedAt = result.pinnedAt,
            doneAt = result.doneAt,
            snoozedUntil = result.snoozedUntil
        )
    }

    /**
     * Revision 53 (`chat:new-worktree`, with `git:write`): the Mac makes a worktree named from
     * [text], the chat's first message, and moves the still-empty chat [id] into it. It sends
     * nothing; the turn follows as usual. The same key and chat find the worktree an earlier
     * attempt made.
     */
    suspend fun moveChatToNewWorktree(
        id: String,
        revision: String,
        text: String,
        idempotencyKey: UUID = UUID.randomUUID()
    ): AidenChatNewWorktree {
        AidenBotWire.validateIdentifier(id, "chatId", AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH)
        // A long message sends only its first 4,000 characters for the name.
        val seed = AidenChatNewWorktree.branchSeed(text)
        return executeRequest(
            "/chats/$id/worktree",
            method = "POST",
            ifMatchRevision = revision,
            idempotencyKey = idempotencyKey,
            bodyJson = json.encodeToString(ChatNewWorktreeRequest(text = seed)),
            // Fetching the base branch and checking it out can take a while.
            requestTimeoutSeconds = 120
        ) { bytes -> AidenChatNewWorktree.decode(String(bytes, Charsets.UTF_8), id) }
    }

    /**
     * Forks [id] at [messageId] (contract revision 21, `chat-fork-v1`).
     * [summaryFocus] is only sent with [withSummary], which needs
     * `chat-fork-summary-v1`; a blank focus asks for an unfocused summary.
     * A replay with the same [idempotencyKey] and body returns the first fork.
     */
    suspend fun forkChat(
        id: String,
        revision: String,
        messageId: String,
        position: AidenChatForkPosition,
        withSummary: Boolean = false,
        summaryFocus: String? = null,
        idempotencyKey: UUID = UUID.randomUUID()
    ): AidenChatForkResult = executeRequest(
        "/chats/$id/fork",
        method = "POST",
        ifMatchRevision = revision,
        idempotencyKey = idempotencyKey,
        bodyJson = json.encodeToString(
            ChatForkRequest(
                messageId = messageId,
                position = position,
                summary = if (withSummary) {
                    ChatForkSummaryRequest(summaryFocus?.trim()?.takeIf { it.isNotEmpty() })
                } else null
            )
        ),
        acceptedStatus = setOf(201),
        botScope = AidenBotPrivateResponseScope.ChatProjection
    ) { bytes ->
        val result = json.decodeFromString<AidenChatForkResult>(String(bytes, Charsets.UTF_8))
        if (result.chat.id == id) throw AidenRemoteClientException.InvalidResponse()
        result
    }

    /**
     * Continues [id], whose workspace folder is gone, in a new chat in [workspaceId] (contract
     * revision 64, `chat:continue-in-new-chat`). The new chat holds the whole conversation
     * through its newest reply and carries no prefill; the original chat stays as it is. A
     * replay with the same [idempotencyKey] and body returns the first new chat.
     */
    suspend fun continueChatInNewChat(
        id: String,
        revision: String,
        workspaceId: String,
        idempotencyKey: UUID = UUID.randomUUID()
    ): AidenChatForkResult = executeRequest(
        "/chats/$id/fork",
        method = "POST",
        ifMatchRevision = revision,
        idempotencyKey = idempotencyKey,
        bodyJson = json.encodeToString(ChatContinueInNewChatRequest(ChatContinueInRequest(workspaceId))),
        acceptedStatus = setOf(201),
        botScope = AidenBotPrivateResponseScope.ChatProjection
    ) { bytes ->
        val result = json.decodeFromString<AidenChatForkResult>(String(bytes, Charsets.UTF_8))
        // A new chat in the chosen workspace that records this chat as its source.
        if (result.chat.id == id || result.chat.workspaceId != workspaceId ||
            result.chat.forkedFrom?.chatId != id || result.prefill != null
        ) {
            throw AidenRemoteClientException.InvalidResponse()
        }
        result
    }

    /** Asks for a failed fork summary again with the same focus. */
    suspend fun retryForkSummary(chatId: String): AidenChat = forkSummaryChatAction(chatId, "retry")

    /** Drops the fork summary, which turns the chat into a plain fork. */
    suspend fun skipForkSummary(chatId: String): AidenChat = forkSummaryChatAction(chatId, "skip")

    /** Stops a running fork summary, which then fails; `cancelled` is false when nothing ran. */
    suspend fun cancelForkSummary(chatId: String): AidenChatForkSummaryCancel = executeRequest(
        "/chats/$chatId/fork-summary/cancel",
        method = "POST"
    ) { bytes -> decode(bytes) }

    private suspend fun forkSummaryChatAction(chatId: String, action: String): AidenChat = executeRequest(
        "/chats/$chatId/fork-summary/$action",
        method = "POST",
        botScope = AidenBotPrivateResponseScope.ChatProjection
    ) { bytes ->
        val chat = json.decodeFromString<AidenChat>(String(bytes, Charsets.UTF_8))
        if (chat.id != chatId) throw AidenRemoteClientException.InvalidResponse()
        chat
    }

    /**
     * Stages one upload for the chat's next turn. With [rawImages] (this phone holds
     * `attachments:raw`, revision 50) a PNG or JPEG picture goes as its own bytes; anything else
     * keeps the JSON envelope. [onProgress] hears the share of the request body sent, 0 to 1.
     */
    suspend fun uploadAttachment(
        chatId: String,
        upload: AidenAttachmentUpload,
        rawImages: Boolean = false,
        onProgress: ((Float) -> Unit)? = null
    ): AidenAttachmentReference {
        val raw = if (rawImages) AidenRawAttachmentUpload.from(upload) else null
        val body: ByteArray
        val contentType: String
        val headers = mutableMapOf<String, String>()
        if (raw != null) {
            body = raw.data
            contentType = raw.mimeType
            headers[AidenRawAttachmentUpload.NAME_HEADER] = raw.encodedName
        } else {
            body = json.encodeToString(upload).toByteArray(Charsets.UTF_8)
            contentType = "application/json"
        }
        return executeRequest(
            "/chats/$chatId/attachments",
            method = "POST",
            headers = headers,
            acceptedStatus = setOf(201),
            customBody = AidenProgressRequestBody(body, contentType.toMediaType(), onProgress)
        ) { bytes -> decode(bytes) }
    }

    suspend fun removeAttachment(chatId: String, attachmentId: String) =
        executeRequest<Unit>(
            "/chats/$chatId/attachments/$attachmentId",
            method = "DELETE",
            acceptedStatus = setOf(204)
        ) {}

    suspend fun attachmentContent(chatId: String, attachmentId: String): AidenAttachmentContent = try {
        withContext(Dispatchers.IO) {
        if (credential.isNullOrEmpty()) {
            AidenDiagnostics.record(AidenDiagnosticArea.AUTHENTICATION, AidenDiagnosticEvent.REQUEST_FAILED, AidenDiagnosticOutcome.FAILED, AidenDiagnosticCode.UNAUTHORIZED)
            throw AidenRemoteClientException.MissingCredential
        }
        val url = "$endpoint/chats/$chatId/attachments/$attachmentId/content"
        val request = Request.Builder()
            .url(url)
            .addHeader("Aiden-Protocol-Version", "1")
            .addHeader("Accept", "image/jpeg, image/png")
            .addHeader("Authorization", "Bearer $credential")
            .get()
            .build()

        val attachmentResponse = try {
            httpClient.newCall(request).await()
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            AidenDiagnostics.record(AidenDiagnosticArea.CONNECTION, AidenDiagnosticEvent.REQUEST_FAILED, AidenDiagnosticOutcome.FAILED, AidenDiagnosticCode.NETWORK)
            throw error
        }
        attachmentResponse.use { response ->
            if (!response.isSuccessful) {
                val bytes = try { response.body.readBounded(1_048_576) } catch (_: Exception) { ByteArray(0) }
                AidenDiagnostics.record(
                    if (response.code == 401 || response.code == 403) AidenDiagnosticArea.AUTHENTICATION else AidenDiagnosticArea.CONNECTION,
                    AidenDiagnosticEvent.REQUEST_FAILED,
                    AidenDiagnosticOutcome.FAILED,
                    if (response.code == 401 || response.code == 403) AidenDiagnosticCode.UNAUTHORIZED else AidenDiagnosticCode.NETWORK
                )
                throw parseError(response.code, bytes, AidenRetryAfter.parseHeader(response.header("Retry-After")))
            }
            val contentType = response.header("Content-Type")?.split(";")?.firstOrNull()?.trim()?.lowercase()
            if (contentType != "image/jpeg" && contentType != "image/png") {
                AidenDiagnostics.record(AidenDiagnosticArea.CONTRACT, AidenDiagnosticEvent.CONTRACT_REJECTED, AidenDiagnosticOutcome.FAILED, AidenDiagnosticCode.INVALID_RESPONSE)
                throw AidenRemoteClientException.InvalidResponse()
            }
            val bytes = try {
                response.body.readBounded(AidenAttachmentImageValidation.MAXIMUM_BYTES)
            } catch (error: CancellationException) {
                throw error
            } catch (_: ResponseBodyLimitExceededException) {
                AidenDiagnostics.record(AidenDiagnosticArea.CONTRACT, AidenDiagnosticEvent.CONTRACT_REJECTED, AidenDiagnosticOutcome.FAILED, AidenDiagnosticCode.INVALID_RESPONSE)
                throw AidenRemoteClientException.InvalidResponse()
            } catch (error: IOException) {
                AidenDiagnostics.record(AidenDiagnosticArea.CONNECTION, AidenDiagnosticEvent.REQUEST_FAILED, AidenDiagnosticOutcome.FAILED, AidenDiagnosticCode.NETWORK)
                throw error
            }
            AidenAttachmentContent(data = bytes, mimeType = contentType)
        }
        }
    } catch (error: CancellationException) {
        AidenDiagnostics.record(AidenDiagnosticArea.CONNECTION, AidenDiagnosticEvent.REQUEST_FAILED, AidenDiagnosticOutcome.CANCELLED, AidenDiagnosticCode.NETWORK)
        throw error
    }

    /**
     * The self-contained viewer page for one inline visual (contract revision 35,
     * `chat-visual-viewer-v1`), drawn in [scheme] and the [theme] preset. The body
     * is `text/html; charset=utf-8`, at most [AidenVisualDocumentRequest.MAXIMUM_BYTES]
     * once OkHttp has transparently undone any gzip encoding.
     */
    suspend fun visualDocument(
        chatId: String,
        visualId: String,
        scheme: AidenVisualDocumentScheme,
        theme: String
    ): String = try {
        if (!AidenVisualDocumentRequest.isValidIdentifier(chatId) ||
            !AidenVisualDocumentRequest.isValidIdentifier(visualId) ||
            !AidenVisualDocumentRequest.isValidTheme(theme)
        ) {
            throw AidenRemoteClientException.InvalidResponse("Invalid visual document request.")
        }
        // Ids are limited to unreserved path characters above; the query values are fixed tokens.
        sandboxedHtmlDocument("/chats/$chatId/visuals/$visualId/document?scheme=${scheme.wire}&theme=$theme")
    } catch (error: CancellationException) {
        AidenDiagnostics.record(AidenDiagnosticArea.CONNECTION, AidenDiagnosticEvent.REQUEST_FAILED, AidenDiagnosticOutcome.CANCELLED, AidenDiagnosticCode.NETWORK)
        throw error
    }

    /**
     * Revision 71: one saved workspace page as a read-only snapshot, in the same self-contained
     * sandboxed viewer document as chat visuals. `aiden serve` answers 404.
     */
    suspend fun workspaceArtifactDocument(
        workspaceId: String,
        artifactId: String,
        scheme: AidenVisualDocumentScheme,
        theme: String
    ): String = try {
        if (!AidenVisualDocumentRequest.isValidIdentifier(workspaceId) ||
            !AidenWorkspaceArtifactSummary.isArtifactId(artifactId) ||
            !AidenVisualDocumentRequest.isValidTheme(theme)
        ) {
            throw AidenRemoteClientException.InvalidResponse("Invalid artifact document request.")
        }
        sandboxedHtmlDocument("/workspaces/$workspaceId/artifacts/$artifactId/document?scheme=${scheme.wire}&theme=$theme")
    } catch (error: CancellationException) {
        AidenDiagnostics.record(AidenDiagnosticArea.CONNECTION, AidenDiagnosticEvent.REQUEST_FAILED, AidenDiagnosticOutcome.CANCELLED, AidenDiagnosticCode.NETWORK)
        throw error
    }

    /** A `text/html; charset=utf-8` viewer document at [path], at most [AidenVisualDocumentRequest.MAXIMUM_BYTES]. */
    private suspend fun sandboxedHtmlDocument(path: String): String =
        withContext(Dispatchers.IO) {
        if (credential.isNullOrEmpty()) {
            AidenDiagnostics.record(AidenDiagnosticArea.AUTHENTICATION, AidenDiagnosticEvent.REQUEST_FAILED, AidenDiagnosticOutcome.FAILED, AidenDiagnosticCode.UNAUTHORIZED)
            throw AidenRemoteClientException.MissingCredential
        }
        val url = "$endpoint$path"
        val request = Request.Builder()
            .url(url)
            .addHeader("Aiden-Protocol-Version", "1")
            .addHeader("Accept", "text/html")
            .addHeader("Authorization", "Bearer $credential")
            .get()
            .build()

        val documentResponse = try {
            httpClient.newCall(request).await()
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            AidenDiagnostics.record(AidenDiagnosticArea.CONNECTION, AidenDiagnosticEvent.REQUEST_FAILED, AidenDiagnosticOutcome.FAILED, AidenDiagnosticCode.NETWORK)
            throw error
        }
        documentResponse.use { response ->
            if (!response.isSuccessful) {
                val bytes = try { response.body.readBounded(1_048_576) } catch (_: Exception) { ByteArray(0) }
                AidenDiagnostics.record(
                    if (response.code == 401 || response.code == 403) AidenDiagnosticArea.AUTHENTICATION else AidenDiagnosticArea.CONNECTION,
                    AidenDiagnosticEvent.REQUEST_FAILED,
                    AidenDiagnosticOutcome.FAILED,
                    if (response.code == 401 || response.code == 403) AidenDiagnosticCode.UNAUTHORIZED else AidenDiagnosticCode.NETWORK
                )
                throw parseError(response.code, bytes, AidenRetryAfter.parseHeader(response.header("Retry-After")))
            }
            val contentType = response.header("Content-Type")?.split(";")?.firstOrNull()?.trim()?.lowercase()
            if (contentType != "text/html") {
                AidenDiagnostics.record(AidenDiagnosticArea.CONTRACT, AidenDiagnosticEvent.CONTRACT_REJECTED, AidenDiagnosticOutcome.FAILED, AidenDiagnosticCode.INVALID_RESPONSE)
                throw AidenRemoteClientException.InvalidResponse()
            }
            val bytes = try {
                response.body.readBounded(AidenVisualDocumentRequest.MAXIMUM_BYTES)
            } catch (error: CancellationException) {
                throw error
            } catch (_: ResponseBodyLimitExceededException) {
                AidenDiagnostics.record(AidenDiagnosticArea.CONTRACT, AidenDiagnosticEvent.CONTRACT_REJECTED, AidenDiagnosticOutcome.FAILED, AidenDiagnosticCode.INVALID_RESPONSE)
                throw AidenRemoteClientException.InvalidResponse()
            } catch (error: IOException) {
                AidenDiagnostics.record(AidenDiagnosticArea.CONNECTION, AidenDiagnosticEvent.REQUEST_FAILED, AidenDiagnosticOutcome.FAILED, AidenDiagnosticCode.NETWORK)
                throw error
            }
            if (bytes.isEmpty()) {
                AidenDiagnostics.record(AidenDiagnosticArea.CONTRACT, AidenDiagnosticEvent.CONTRACT_REJECTED, AidenDiagnosticOutcome.FAILED, AidenDiagnosticCode.INVALID_RESPONSE)
                throw AidenRemoteClientException.InvalidResponse()
            }
            String(bytes, Charsets.UTF_8)
        }
        }

    /**
     * Revision 46 (`chat-browser-recordings-v1`): the video a completed
     * `browser_recording_stop` step in [chatId] names, streamed to
     * a unique `.mp4` or `.webm` in [directory] for each Play, rather than held in memory.
     * Only MP4 or WebM with `no-store` and `nosniff`, non-empty and at most
     * 128 MiB, is accepted; a refused body leaves no file behind. A recording
     * the Mac no longer has answers 404, thrown as [AidenRemoteClientException.Server].
     */
    suspend fun browserRecording(chatId: String, recordingId: String, directory: File): AidenBrowserRecordingFile {
        var savedFile: File? = null
        try {
            return withContext(Dispatchers.IO) {
                if (!AidenVisualDocumentRequest.isValidIdentifier(chatId) || !AidenBrowserRecordingRecap.isValidId(recordingId)) {
                    throw AidenRemoteClientException.InvalidResponse("Invalid browser recording request.")
                }
                if (credential.isNullOrEmpty()) throw AidenRemoteClientException.MissingCredential
                // Both ids are limited to unreserved path characters above.
                val request = Request.Builder()
                    .url("$endpoint/chats/$chatId/recordings/$recordingId")
                    .addHeader("Aiden-Protocol-Version", "1")
                    .addHeader("Accept", "video/mp4, video/webm")
                    .addHeader("Authorization", "Bearer $credential")
                    .get()
                    .build()
                httpClient.newCall(request).await().use { response ->
                    if (!response.isSuccessful) {
                        val bytes = try { response.body.readBounded(1_048_576) } catch (_: Exception) { ByteArray(0) }
                        throw parseError(response.code, bytes, AidenRetryAfter.parseHeader(response.header("Retry-After")))
                    }
                    val mimeType = response.header("Content-Type")?.split(";")?.firstOrNull()?.trim()?.lowercase()
                    if (mimeType == null || mimeType !in AidenBrowserRecordingRecap.MIME_TYPES ||
                        response.header("Cache-Control")?.lowercase() != "no-store" ||
                        response.header("X-Content-Type-Options")?.lowercase() != "nosniff"
                    ) {
                        AidenDiagnostics.record(AidenDiagnosticArea.CONTRACT, AidenDiagnosticEvent.CONTRACT_REJECTED, AidenDiagnosticOutcome.FAILED, AidenDiagnosticCode.INVALID_RESPONSE)
                        throw AidenRemoteClientException.InvalidResponse()
                    }
                    if (!directory.isDirectory && !directory.mkdirs() && !directory.isDirectory) {
                        throw IOException("recording directory unavailable")
                    }
                    val target = File(directory, "$recordingId-${UUID.randomUUID()}.${AidenBrowserRecordingRecap.extension(mimeType)}")
                    val partial = File(directory, "${target.name}.part")
                    try {
                        val written = try {
                            response.body.writeBounded(partial, AidenBrowserRecordingRecap.MAX_BYTES) { isActive }
                        } catch (_: ResponseBodyLimitExceededException) {
                            AidenDiagnostics.record(AidenDiagnosticArea.CONTRACT, AidenDiagnosticEvent.CONTRACT_REJECTED, AidenDiagnosticOutcome.FAILED, AidenDiagnosticCode.INVALID_RESPONSE)
                            throw AidenRemoteClientException.InvalidResponse()
                        }
                        if (written == 0L) throw AidenRemoteClientException.InvalidResponse()
                        if (!partial.renameTo(target)) throw IOException("recording could not be saved")
                    } finally {
                        partial.delete()
                    }
                    AidenBrowserRecordingFile(target, mimeType).also { savedFile = target }
                }
            }
        } catch (error: Throwable) {
            // withContext may discard a successfully saved result when its
            // caller is cancelled before resuming. That file has no player.
            withContext(NonCancellable + Dispatchers.IO) { savedFile?.delete() }
            throw error
        }
    }

    suspend fun startTurn(
        chatId: String,
        request: AidenTurnStart,
        idempotencyKey: UUID = UUID.randomUUID()
    ): AidenTurnStartResponse = executeRequest(
        "/chats/$chatId/turns",
        method = "POST",
        bodyJson = json.encodeToString(request),
        idempotencyKey = idempotencyKey,
        acceptedStatus = setOf(202),
        botScope = AidenBotPrivateResponseScope.ChatProjection
    ) { bytes -> decode(bytes) }

    suspend fun streamStatus(id: String): AidenStreamStatus = executeRequest("/streams/$id") { bytes -> decode(bytes) }

    suspend fun streamStatus(chatId: String, streamId: String): AidenStreamStatus = streamStatus(streamId)

    suspend fun streamApproval(id: String): AidenStreamApprovalSnapshot = executeRequest("/streams/$id/approval") { bytes -> decode(bytes) }

    suspend fun pendingApproval(chatId: String, streamId: String): AidenStreamPendingApproval? =
        streamApproval(streamId).approval

    suspend fun cancelStream(
        id: String,
        idempotencyKey: UUID = UUID.randomUUID()
    ): AidenStreamStatus = executeRequest(
        "/streams/$id/cancel",
        method = "POST",
        retryConnectionFailure = false,
        idempotencyKey = idempotencyKey,
        acceptedStatus = setOf(202)
    ) { bytes -> decode(bytes) }

    suspend fun cancelTurn(chatId: String, turnId: String) {
        cancelStream(turnId)
    }

    /** Remote Slice 2: mid-flight input bound to the displayed stream. Control
     * writes never auto-retry; the stable request UUID makes manual retries
     * replay the Mac's original admission outcome. */
    suspend fun submitStreamInput(
        id: String,
        input: AidenStreamInputRequest,
        idempotencyKey: UUID
    ): AidenStreamInputResult = executeRequest(
        "/streams/$id/inputs",
        method = "POST",
        retryConnectionFailure = false,
        bodyJson = json.encodeToString(input),
        idempotencyKey = idempotencyKey
    ) { bytes -> decode(bytes) }

    suspend fun respondToApproval(
        id: String,
        decision: AidenApprovalDecision,
        scope: AidenApprovalScope? = null,
        idempotencyKey: UUID = UUID.randomUUID()
    ): AidenApprovalResponse = executeRequest(
        "/approvals/$id/respond",
        method = "POST",
        retryConnectionFailure = false,
        bodyJson = json.encodeToString(AidenApprovalRequest.of(decision, scope)),
        idempotencyKey = idempotencyKey
    ) { bytes -> decode(bytes) }

    suspend fun respondToApproval(
        chatId: String,
        approvalId: String,
        decision: AidenApprovalDecision,
        idempotencyKey: UUID = UUID.randomUUID()
    ): AidenApprovalResponse = respondToApproval(approvalId, decision, idempotencyKey = idempotencyKey)

    /** Authoritative pending-question snapshot for one stream. Returns
     * `{question: null}` when no prompt is pending. */
    suspend fun streamQuestion(id: String): AidenStreamQuestionSnapshot = executeRequest("/streams/$id/question") { bytes ->
        AidenQuestionContractCodec.parseSnapshot(
            json.parseToJsonElement(String(bytes, Charsets.UTF_8))
        )
    }

    suspend fun pendingQuestion(chatId: String, streamId: String): AidenStreamPendingQuestion? =
        streamQuestion(streamId).question

    /** Bounded invocable-skill catalog for one chat. Bot chats are narrowed to
     * the Bot's currently admitted skills; the catalog is presentation input
     * only — the Mac re-validates every lease redemption at turn admission. */
    suspend fun chatSkills(chatId: String): AidenRemoteSkillCatalog = executeRequest(
        "/chats/$chatId/skills",
        botScope = AidenBotPrivateResponseScope.Root("chatSkills")
    ) { bytes ->
        AidenSkillContractCodec.parseCatalog(
            json.parseToJsonElement(String(bytes, Charsets.UTF_8))
        )
    }

    /** Question responses never auto-retry; the stable request UUID makes a
     * manual retry replay the Mac's original outcome. */
    suspend fun respondToQuestion(
        id: String,
        response: AidenQuestionRespondRequest,
        idempotencyKey: UUID
    ): AidenQuestionRespondResponse = executeRequest(
        "/questions/$id/respond",
        method = "POST",
        retryConnectionFailure = false,
        bodyJson = response.toJson().toString(),
        idempotencyKey = idempotencyKey
    ) { bytes ->
        AidenQuestionContractCodec.parseRespondResponse(
            json.parseToJsonElement(String(bytes, Charsets.UTF_8))
        )
    }

    fun streamEvents(
        id: String,
        after: Int = 0
    ): Flow<AidenRemoteStreamEvent> = sseEvents(
        path = "/streams/$id/events",
        expectedStreamId = id,
        after = after,
        expectedChannel = AidenSSEParser.ExpectedChannel.PARENT_STREAM
    )

    /** Standalone chat-scoped progress journal; it never mirrors parent turns. */
    fun progressEvents(
        chatId: String,
        after: Int = 0,
        epoch: String? = null,
        onOpen: suspend (Boolean) -> Unit = {}
    ): Flow<AidenRemoteStreamEvent> = sseEvents(
        path = "/chats/$chatId/progress/events",
        expectedStreamId = chatId,
        after = after,
        expectedChannel = AidenSSEParser.ExpectedChannel.CHAT_PROGRESS,
        epoch = epoch,
        onOpen = onOpen
    )

    // --- Contract revision 24: runs started on the Mac or by the scheduler ---

    /** Revision 73 (`runs:prompt-snapshot`): direct pending approval/question snapshot for a chat's active run. */
    suspend fun currentRunPendingPrompt(chatId: String): AidenCurrentRunPrompt {
        AidenBotWire.validateIdentifier(chatId, "chatId", AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH)
        return executeRequest(
            "/chats/$chatId/runs/current/prompt",
            maximumResponseBytes = AidenRemoteProtocol.MAX_JSON_BODY_BYTES
        ) { bytes ->
            val prompt = AidenSeamlessSyncWire.currentRunPrompt(bytes)
            if (prompt.chatId != chatId) {
                throw AidenRemoteContractException.ProtocolViolation("Current run prompt chatId does not match requested chat.")
            }
            prompt
        }
    }

    /** Revision 73 (`inbox:events`): phone-only lightweight invalidation hint stream on `GET /inbox/events`. */
    fun inboxEvents(): Flow<AidenInboxHintEvent> = rawSseEvents(
        path = "/inbox/events",
        after = 0
    ) { stream -> AidenInboxHintStream.parse(stream) }

    /** The chat's newest run, possibly already ended. The first frame fixes
     * the run identity; a frame naming any other run ends the feed. */
    fun currentRunEvents(chatId: String): Flow<AidenRemoteRunEvent> = rawSseEvents(
        path = "/chats/$chatId/runs/current/events",
        after = 0,
        runCheckpoint = true
    ) { stream -> AidenRunSSEParser.parseStream(stream, expectedRunId = null) }

    /** One run's feed, resumed after [after] with `?after` and `Last-Event-ID`. */
    fun runEvents(runId: String, after: Int = 0): Flow<AidenRemoteRunEvent> = rawSseEvents(
        path = "/runs/$runId/events",
        after = after,
        runCheckpoint = true
    ) { stream -> AidenRunSSEParser.parseStream(stream, expectedRunId = runId) }

    /** Stop a run this phone did not start. Control writes never auto-retry. */
    suspend fun cancelRun(
        runId: String,
        idempotencyKey: UUID = UUID.randomUUID()
    ): AidenRemoteRunCancelResult = executeRequest(
        "/runs/$runId/cancel",
        method = "POST",
        retryConnectionFailure = false,
        bodyJson = "{}",
        idempotencyKey = idempotencyKey,
        acceptedStatus = setOf(202)
    ) { bytes ->
        val obj = runResponseObject(bytes)
        val result = AidenRemoteRunCancelResult(
            runId = obj.requiredString("runId"),
            chatId = obj.requiredString("chatId"),
            state = obj.requiredString("state"),
            cancelRequested = (obj["cancelRequested"] as? JsonPrimitive)?.takeIf { !it.isString }?.booleanOrNull
                ?: throw AidenRemoteClientException.InvalidResponse()
        )
        if (result.runId != runId) throw AidenRemoteClientException.InvalidResponse()
        result
    }

    /** First responder wins: a loser receives `409 approval_resolved` naming
     * the winning decision. A deny never carries a remembered scope. */
    suspend fun respondToRunApproval(
        runId: String,
        approvalId: String,
        decision: AidenApprovalDecision,
        scope: AidenApprovalScope? = null,
        idempotencyKey: UUID = UUID.randomUUID()
    ): AidenRemoteRunApprovalResult {
        val decisionWire = if (decision == AidenApprovalDecision.ALLOW) "allow" else "deny"
        val body = buildJsonObject {
            put("decision", decisionWire)
            if (decision == AidenApprovalDecision.ALLOW && scope != null) put("scope", scope.wireName)
        }
        return executeRequest(
            "/runs/$runId/approvals/$approvalId/respond",
            method = "POST",
            retryConnectionFailure = false,
            bodyJson = body.toString(),
            idempotencyKey = idempotencyKey
        ) { bytes ->
            val obj = runResponseObject(bytes)
            if (obj.requiredString("runId") != runId || obj.requiredString("approvalId") != approvalId) {
                throw AidenRemoteClientException.InvalidResponse()
            }
            val echoed = when (obj.requiredString("decision")) {
                "allow" -> AidenApprovalDecision.ALLOW
                "deny" -> AidenApprovalDecision.DENY
                else -> throw AidenRemoteClientException.InvalidResponse()
            }
            val echoedScope = (obj["scope"] as? JsonPrimitive)?.takeIf { it.isString }?.content?.let { raw ->
                AidenApprovalScope.entries.firstOrNull { it.wireName == raw }
                    ?: throw AidenRemoteClientException.InvalidResponse()
            }
            AidenRemoteRunApprovalResult(runId, approvalId, echoed, echoedScope, obj.requiredInstant("resolvedAt"))
        }
    }

    /** First responder wins: a loser receives `409 question_already_resolved`. */
    suspend fun respondToRunQuestion(
        runId: String,
        promptId: String,
        response: AidenQuestionRespondRequest,
        idempotencyKey: UUID
    ): AidenRemoteRunQuestionResult = executeRequest(
        "/runs/$runId/questions/$promptId/respond",
        method = "POST",
        retryConnectionFailure = false,
        bodyJson = response.toJson().toString(),
        idempotencyKey = idempotencyKey
    ) { bytes ->
        val obj = runResponseObject(bytes)
        if (obj.requiredString("runId") != runId || obj.requiredString("promptId") != promptId) {
            throw AidenRemoteClientException.InvalidResponse()
        }
        AidenRemoteRunQuestionResult(runId, promptId, obj.requiredString("outcome"), obj.requiredInstant("resolvedAt"))
    }

    private fun runResponseObject(bytes: ByteArray): JsonObject =
        runCatching { json.parseToJsonElement(String(bytes, Charsets.UTF_8)) }.getOrNull() as? JsonObject
            ?: throw AidenRemoteClientException.InvalidResponse()

    private fun JsonObject.requiredString(key: String): String =
        (this[key] as? JsonPrimitive)?.takeIf { it.isString }?.content?.takeIf { it.isNotEmpty() }
            ?: throw AidenRemoteClientException.InvalidResponse()

    private fun JsonObject.requiredInstant(key: String): Instant =
        runCatching { Instant.parse(requiredString(key)) }.getOrNull()
            ?: throw AidenRemoteClientException.InvalidResponse()

    private fun sseEvents(
        path: String,
        expectedStreamId: String,
        after: Int,
        expectedChannel: AidenSSEParser.ExpectedChannel,
        epoch: String? = null,
        onOpen: suspend (Boolean) -> Unit = {}
    ): Flow<AidenRemoteStreamEvent> = rawSseEvents(path, after, epoch, onOpen) { stream ->
        AidenSSEParser.parseStream(
            stream,
            expectedStreamId = expectedStreamId,
            startSequence = if (expectedChannel == AidenSSEParser.ExpectedChannel.CHAT_PROGRESS) 0 else after,
            expectedChannel = expectedChannel
        )
    }

    private fun <T> rawSseEvents(
        path: String,
        after: Int,
        epoch: String? = null,
        onOpen: suspend (Boolean) -> Unit = {},
        runCheckpoint: Boolean = false,
        lastEventId: String? = null,
        parse: (java.io.InputStream) -> Flow<T>
    ): Flow<T> = callbackFlow {
        if (credential.isNullOrEmpty()) {
            AidenDiagnostics.record(AidenDiagnosticArea.AUTHENTICATION, AidenDiagnosticEvent.REQUEST_FAILED, AidenDiagnosticOutcome.FAILED, AidenDiagnosticCode.UNAUTHORIZED)
            close(AidenRemoteClientException.MissingCredential)
            return@callbackFlow
        }
        val query = if (after > 0) "?after=$after" else ""
        val url = "$endpoint$path$query"
        val requestBuilder = Request.Builder()
            .url(url)
            .addHeader("Aiden-Protocol-Version", "1")
            .addHeader("Accept", "text/event-stream")

        if (!credential.isNullOrEmpty()) {
            requestBuilder.addHeader("Authorization", "Bearer $credential")
        }
        val headerLastEventId = lastEventId?.trim()?.takeIf {
            it.isNotEmpty() && it.all { ch -> ch.code in 0x21..0x7E }
        } ?: if (after > 0) after.toString() else null
        if (headerLastEventId != null) {
            requestBuilder.addHeader("Last-Event-ID", headerLastEventId)
        }

        if (runCheckpoint) requestBuilder.header("Aiden-Run-Checkpoint", "1")
        epoch?.let { requestBuilder.header("Aiden-Progress-Epoch", it) }
        val call = httpClient.newCall(requestBuilder.build())
        val readerJob = launch(Dispatchers.IO) {
            try {
                call.execute().use { response ->
                    if (!response.isSuccessful) {
                        val bytes = response.body?.bytes() ?: ByteArray(0)
                        throw parseError(response.code, bytes, AidenRetryAfter.parseHeader(response.header("Retry-After")))
                    }
                    onOpen(response.header("Aiden-Progress-Resumed") == "true")
                    val stream = response.body?.byteStream()
                        ?: throw AidenRemoteClientException.InvalidResponse()
                    parse(stream).collect { event -> send(event) }
                }
                close()
            } catch (error: Exception) {
                if (isActive) {
                    val area: AidenDiagnosticArea
                    val code: AidenDiagnosticCode
                    when (error) {
                        is AidenRemoteClientException.Server -> {
                            area = if (error.isUnauthorized) AidenDiagnosticArea.AUTHENTICATION else AidenDiagnosticArea.CONNECTION
                            code = if (area == AidenDiagnosticArea.AUTHENTICATION) AidenDiagnosticCode.UNAUTHORIZED else AidenDiagnosticCode.NETWORK
                        }
                        is IOException -> {
                            area = AidenDiagnosticArea.CONNECTION
                            code = AidenDiagnosticCode.NETWORK
                        }
                        else -> {
                            area = AidenDiagnosticArea.STREAM
                            code = AidenDiagnosticCode.INVALID_RESPONSE
                        }
                    }
                    AidenDiagnostics.record(area, AidenDiagnosticEvent.STREAM_INTERRUPTED, AidenDiagnosticOutcome.FAILED, code)
                    close(error)
                }
            }
        }
        awaitClose {
            call.cancel()
            readerJob.cancel()
        }
    }

    fun openStream(chatId: String, streamId: String, lastEventId: Int? = null): Flow<AidenRemoteStreamEvent> =
        streamEvents(streamId, lastEventId ?: 0)

    // --- Bots ---
    /** Strict revision-25 codec for Bot DTOs: removed fields such as `favorites` are rejected. */
    private val botJson = AidenBotWireJson.json

    /**
     * Decodes one Bot response strictly. A shape this build can't read (for example a
     * revision-24 Mac's `favorites` or `archived` Bots) becomes the plain "update Aiden"
     * contract error instead of a raw serializer message.
     */
    private fun <T> decodeBotWire(serializer: kotlinx.serialization.KSerializer<T>, text: String): T = try {
        botJson.decodeFromString(serializer, text)
    } catch (_: kotlinx.serialization.SerializationException) {
        throw AidenBotContractException.InvalidField("bot response")
    }

    suspend fun setBotMessaging(enabled: Boolean): AidenBotMessagingSettings = executeRequest(
        "/bots/messaging", method = "PUT",
        bodyJson = botJson.encodeToString(AidenBotMessagingSettings.serializer(), AidenBotMessagingSettings(enabled))
    ) { bytes -> decodeBotWire(AidenBotMessagingSettings.serializer(), String(bytes, Charsets.UTF_8)) }

    suspend fun bots(): AidenBotList = executeRequest(
        "/bots",
        botScope = AidenBotPrivateResponseScope.Root("botList")
    ) { bytes ->
        decodeBotWire(AidenBotList.serializer(), String(bytes, Charsets.UTF_8))
    }

    suspend fun bot(id: String): AidenBotDetail = executeRequest(
        "/bots/$id",
        botScope = AidenBotPrivateResponseScope.Root("botDetail")
    ) { bytes ->
        val detail = decodeBotWire(AidenBotDetail.serializer(), String(bytes, Charsets.UTF_8))
        if (detail.id != id) throw AidenRemoteClientException.InvalidResponse()
        detail
    }

    suspend fun createBot(
        request: AidenBotCreateRequest,
        idempotencyKey: UUID = UUID.randomUUID()
    ): AidenBotDetail = executeRequest(
        "/bots",
        method = "POST",
        bodyJson = botJson.encodeToString(AidenBotCreateRequest.serializer(), request),
        idempotencyKey = idempotencyKey,
        acceptedStatus = setOf(201),
        botScope = AidenBotPrivateResponseScope.Root("botDetail")
    ) { bytes ->
        decodeBotWire(AidenBotDetail.serializer(), String(bytes, Charsets.UTF_8))
    }

    /**
     * `PATCH /bots/{id}`. The patch's `chatActivity` goes out only when [supportsBotActivity]:
     * an older Mac refuses the key, so a patch that changes nothing else is refused here with
     * [AidenBotContractException.InvalidCombination] before anything is sent.
     */
    suspend fun updateBotIdentity(
        id: String,
        revision: String,
        patch: AidenBotIdentityPatch,
        supportsBotActivity: Boolean = false,
        supportsBotMessaging: Boolean = false
    ): AidenBotDetail = executeRequest(
        "/bots/$id",
        method = "PATCH",
        ifMatchRevision = revision,
        bodyJson = botJson.encodeToString(
            AidenBotIdentityPatch.serializer(),
            patch.also { if (it.botMessaging != null && !supportsBotMessaging) throw AidenBotContractException.InvalidCombination("bot messaging unsupported") }.forHost(supportsBotActivity) ?: throw AidenBotContractException.InvalidCombination("chat activity unsupported")
        ),
        botScope = AidenBotPrivateResponseScope.Root("botDetail")
    ) { bytes ->
        val detail = decodeBotWire(AidenBotDetail.serializer(), String(bytes, Charsets.UTF_8))
        if (detail.id != id) throw AidenRemoteClientException.InvalidResponse()
        detail
    }

    /**
     * Revision 25 (`bot-delete-v1`): permanently erases a Bot. `204 No Content` on success;
     * a `404` means the Bot is already gone, which is the outcome the caller wanted.
     */
    suspend fun deleteBot(id: String, revision: String) {
        AidenBotWire.validateIdentifier(id, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        executeRequest(
            "/bots/$id",
            method = "DELETE",
            ifMatchRevision = revision,
            retryConnectionFailure = false,
            acceptedStatus = setOf(204, 404)
        ) { }
    }

    // --- Revision 25: durable Bot session (`bot-durable-session-v1`) ---

    suspend fun botSession(botId: String): AidenBotSession {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        return executeRequest(
            "/bots/$botId/session",
            botScope = AidenBotPrivateResponseScope.Root("botSession")
        ) { bytes ->
            val session = decodeBotWire(AidenBotSession.serializer(), String(bytes, Charsets.UTF_8))
            if (session.botId != botId) throw AidenRemoteClientException.InvalidResponse()
            session
        }
    }

    /**
     * The session's live feed. The first frame of every connection is a snapshot unless a Revision
     * 73 host replays from [lastEventId] (`<epoch>:<seq>`), sent only via `Last-Event-ID` header
     * (never `?after=`).
     */
    fun botSessionEvents(botId: String, lastEventId: String? = null): Flow<AidenBotSessionEvent> {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        return rawSseEvents("/bots/$botId/session/events", after = 0, lastEventId = lastEventId) { stream ->
            AidenBotSessionEventStream.parse(stream, expectedBotId = botId)
        }
    }

    /**
     * `POST /bots/{id}/messages`: sends one turn. Control writes never auto-retry; a manual retry
     * reuses [idempotencyKey]. [whenBusy] goes out only when [supportsBotActivity] (the Mac
     * announces `bot-activity-v1` and this phone holds `bot:activity`): an older Mac refuses the key.
     * Revision 33 (`bot-attachments-v1`): [attachmentIds] spends staged uploads; text may be empty.
     */
    suspend fun sendBotMessage(
        botId: String,
        text: String,
        idempotencyKey: UUID,
        whenBusy: AidenStreamInputMode? = null,
        supportsBotActivity: Boolean = false,
        attachmentIds: List<String> = emptyList()
    ): AidenBotSessionSendResponse {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        val request = AidenBotSessionSendRequest(
            text = text,
            whenBusy = whenBusy.takeIf { supportsBotActivity },
            attachmentIds = attachmentIds.takeIf { it.isNotEmpty() }
        )
        val body = botJson.encodeToString(AidenBotSessionSendRequest.serializer(), request)
        return executeRequest(
            "/bots/$botId/messages",
            method = "POST",
            bodyJson = body,
            idempotencyKey = idempotencyKey,
            retryConnectionFailure = false,
            acceptedStatus = setOf(200, 201, 202),
            botScope = AidenBotPrivateResponseScope.Root("botSessionSend")
        ) { bytes ->
            decodeBotWire(AidenBotSessionSendResponse.serializer(), String(bytes, Charsets.UTF_8))
        }
    }

    /**
     * Revision 33 (`bot-attachments-v1`): stages one image or text file for this device's next
     * message to the Bot. The reference is single-use. With [rawImages] (this phone holds
     * `attachments:raw`, revision 50) a PNG or JPEG picture goes as its own bytes; anything else
     * keeps the JSON envelope. [onProgress] hears the share of the request body sent, 0 to 1.
     */
    suspend fun uploadBotAttachment(
        botId: String,
        upload: AidenAttachmentUpload,
        rawImages: Boolean = false,
        onProgress: ((Float) -> Unit)? = null
    ): AidenAttachmentReference {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        val raw = if (rawImages) AidenRawAttachmentUpload.from(upload) else null
        val body: ByteArray
        val contentType: String
        val headers = mutableMapOf<String, String>()
        if (raw != null) {
            body = raw.data
            contentType = raw.mimeType
            headers[AidenRawAttachmentUpload.NAME_HEADER] = raw.encodedName
        } else {
            body = json.encodeToString(upload).toByteArray(Charsets.UTF_8)
            contentType = "application/json"
        }
        return executeRequest(
            "/bots/$botId/attachments",
            method = "POST",
            headers = headers,
            acceptedStatus = setOf(201),
            customBody = AidenProgressRequestBody(body, contentType.toMediaType(), onProgress)
        ) { bytes ->
            strictContractDecode {
                strictJsonParser.decodeFromString<AidenAttachmentReference>(String(bytes, Charsets.UTF_8))
            }
        }
    }

    /** Drops a staged Bot upload the person removed before sending; an unknown reference is already gone. */
    suspend fun removeBotAttachment(botId: String, attachmentId: String) {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        if (!AidenBotSessionWire.isAttachmentId(attachmentId)) {
            throw AidenRemoteClientException.InvalidResponse()
        }
        executeRequest<Unit>(
            "/bots/$botId/attachments/$attachmentId",
            method = "DELETE",
            acceptedStatus = setOf(204)
        ) {}
    }

    /** Bot chats read attachment bytes through the same chat attachment content route. */
    suspend fun botAttachmentContent(chatId: String, attachmentId: String): AidenAttachmentContent =
        attachmentContent(chatId, attachmentId)

    suspend fun resumeBotSession(botId: String, idempotencyKey: UUID, request: AidenBotResumeRequest = AidenBotResumeRequest()): AidenBotSessionStateView {
        AidenRoutineModelWire.id(botId)
        return executeRequest("/bots/$botId/resume", method = "POST",
            bodyJson = botJson.encodeToString(AidenBotResumeRequest.serializer(), request),
            idempotencyKey = idempotencyKey, retryConnectionFailure = false, acceptedStatus = setOf(200,202),
            botScope = AidenBotPrivateResponseScope.Root("botSessionResume")) { bytes ->
            decodeBotWire(AidenBotSessionStateView.serializer(), String(bytes, Charsets.UTF_8))
        }
    }

    suspend fun dismissBotSession(botId: String, idempotencyKey: UUID): AidenBotSessionStateView =
        botSessionControl(botId, "dismiss", idempotencyKey)

    suspend fun stopBotSession(botId: String, idempotencyKey: UUID): AidenBotSessionStateView =
        botSessionControl(botId, "stop", idempotencyKey)

    /**
     * Answers the Bot's waiting A–E question. The request UUID is the idempotency key,
     * so a retried answer replays the same receipt.
     */
    suspend fun answerBotQuestion(
        botId: String,
        waitId: String,
        request: AidenQuestionRespondRequest,
        idempotencyKey: UUID
    ): AidenBotQuestionAnswerReceipt {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        AidenBotWire.validateIdentifier(waitId, "waitId", 64)
        return executeRequest(
            "/bots/$botId/questions/$waitId/answer",
            method = "POST",
            bodyJson = request.toJson().toString(),
            idempotencyKey = idempotencyKey,
            retryConnectionFailure = false,
            acceptedStatus = setOf(200),
            botScope = AidenBotPrivateResponseScope.Root("botSessionQuestionAnswer")
        ) { bytes ->
            val receipt = botJson.decodeFromString(AidenBotQuestionAnswerReceipt.serializer(), String(bytes, Charsets.UTF_8))
            if (receipt.waitId != waitId) throw AidenRemoteClientException.InvalidResponse()
            receipt
        }
    }

    /**
     * Revision 37 (`bot:handoffs`): answers the step the Bot handed back, Done or Skip. The key
     * makes a retried answer replay the same receipt; `handoff_expired` means the card was
     * already answered or closed.
     */
    suspend fun respondBotPlan(botId: String, planId: String, request: AidenBotPlanRespondRequest, idempotencyKey: UUID): AidenBotPlanRespondReceipt {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        AidenBotPlanWire.id(planId)
        return executeRequest(
            "/bots/$botId/plans/$planId/respond", method = "POST",
            bodyJson = botJson.encodeToString(AidenBotPlanRespondRequest.serializer(), request),
            idempotencyKey = idempotencyKey, retryConnectionFailure = false, acceptedStatus = setOf(200),
            botScope = AidenBotPrivateResponseScope.Root("botPlans")
        ) { bytes ->
            val receipt = decodeBotWire(AidenBotPlanRespondReceipt.serializer(), String(bytes, Charsets.UTF_8))
            if (receipt.planId != planId) throw AidenRemoteClientException.InvalidResponse()
            receipt
        }
    }

    suspend fun answerBotAccessRequest(
        botId: String, waitId: String, request: AidenBotAccessAnswerRequest, idempotencyKey: UUID
    ): AidenBotAccessAnswerReceipt {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        AidenBotHandoffWire.validateWaitId(waitId)
        return executeRequest(
            "/bots/$botId/access-requests/$waitId/answer", method = "POST",
            bodyJson = botJson.encodeToString(AidenBotAccessAnswerRequest.serializer(), request),
            idempotencyKey = idempotencyKey, retryConnectionFailure = false, acceptedStatus = setOf(200),
            botScope = AidenBotPrivateResponseScope.Root("botAccessAnswer")
        ) { bytes -> decodeBotWire(AidenBotAccessAnswerReceipt.serializer(), String(bytes, Charsets.UTF_8)) }
    }

    suspend fun answerBotHandoff(
        botId: String,
        waitId: String,
        request: AidenBotHandoffAnswerRequest,
        idempotencyKey: UUID
    ): AidenBotHandoffAnswerReceipt {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        AidenBotHandoffWire.validateWaitId(waitId)
        return executeRequest(
            "/bots/$botId/handoffs/$waitId/answer",
            method = "POST",
            bodyJson = botJson.encodeToString(AidenBotHandoffAnswerRequest.serializer(), request),
            idempotencyKey = idempotencyKey,
            retryConnectionFailure = false,
            acceptedStatus = setOf(200),
            botScope = AidenBotPrivateResponseScope.Root("botHandoffAnswer")
        ) { bytes ->
            val receipt = decodeBotWire(AidenBotHandoffAnswerReceipt.serializer(), String(bytes, Charsets.UTF_8))
            if (receipt.waitId != waitId) throw AidenRemoteClientException.InvalidResponse()
            receipt
        }
    }

    /** Revision 37: asks the Mac to bring a sign-in hand-off's browser forward, to finish it there. */
    suspend fun openBotHandoffOnMac(botId: String, waitId: String, idempotencyKey: UUID): AidenBotHandoffOpenOnMacReceipt {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        AidenBotHandoffWire.validateWaitId(waitId)
        return executeRequest(
            "/bots/$botId/handoffs/$waitId/open-on-mac",
            method = "POST",
            bodyJson = "{}",
            idempotencyKey = idempotencyKey,
            retryConnectionFailure = false,
            acceptedStatus = setOf(200),
            botScope = AidenBotPrivateResponseScope.Root("botHandoffOpenOnMac")
        ) { bytes ->
            val receipt = decodeBotWire(AidenBotHandoffOpenOnMacReceipt.serializer(), String(bytes, Charsets.UTF_8))
            if (receipt.waitId != waitId) throw AidenRemoteClientException.InvalidResponse()
            receipt
        }
    }

    /** Revision 37: `POST /bots/{id}/pause` with `{}`. A paused Bot doesn't reply or run routines. */
    suspend fun pauseBot(botId: String, idempotencyKey: UUID): AidenBotSessionStateView =
        botSessionControl(botId, "pause", idempotencyKey)

    /** Revision 37: lifts the pause with a body-less `DELETE /bots/{id}/pause`. */
    suspend fun unpauseBot(botId: String, idempotencyKey: UUID): AidenBotSessionStateView {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        return executeRequest(
            "/bots/$botId/pause",
            method = "DELETE",
            idempotencyKey = idempotencyKey,
            retryConnectionFailure = false,
            acceptedStatus = setOf(200),
            botScope = AidenBotPrivateResponseScope.Root("botSessionResume")
        ) { bytes ->
            decodeBotWire(AidenBotSessionStateView.serializer(), String(bytes, Charsets.UTF_8))
        }
    }

    /** Revision 42 (`bot:issues`): carries out one action a "Needs you" card offers. */
    suspend fun actOnBotIssue(
        botId: String,
        issueId: String,
        request: AidenBotIssueActRequest,
        idempotencyKey: UUID
    ): AidenBotIssueActReceipt {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        AidenRemoteIssueWire.validateId(issueId, "issueId")
        return executeRequest(
            "/bots/$botId/issues/$issueId/act",
            method = "POST",
            bodyJson = json.encodeToString(AidenBotIssueActRequest.serializer(), request),
            idempotencyKey = idempotencyKey,
            retryConnectionFailure = false,
            acceptedStatus = setOf(200),
            botScope = AidenBotPrivateResponseScope.Root("botIssues")
        ) { bytes ->
            decodeBotWire(AidenBotIssueActReceipt.serializer(), String(bytes, Charsets.UTF_8))
        }
    }

    private suspend fun botSessionControl(botId: String, action: String, idempotencyKey: UUID): AidenBotSessionStateView {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        return executeRequest(
            "/bots/$botId/$action",
            method = "POST",
            bodyJson = "{}",
            idempotencyKey = idempotencyKey,
            retryConnectionFailure = false,
            acceptedStatus = setOf(200, 202),
            botScope = AidenBotPrivateResponseScope.Root("botSessionResume")
        ) { bytes ->
            decodeBotWire(AidenBotSessionStateView.serializer(), String(bytes, Charsets.UTF_8))
        }
    }

    // --- Revision 25: routines (`bot-routines-v1`) ---

    suspend fun botRoutines(botId: String): AidenBotRoutineList {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        return executeRequest(
            "/bots/$botId/routines",
            botScope = AidenBotPrivateResponseScope.Root("botRoutines")
        ) { bytes ->
            val list = decodeBotWire(AidenBotRoutineList.serializer(), String(bytes, Charsets.UTF_8))
            if (list.routines.any { it.botId != botId }) throw AidenRemoteClientException.InvalidResponse()
            list
        }
    }

    suspend fun createBotRoutine(
        botId: String,
        request: AidenBotRoutineCreateRequest,
        idempotencyKey: UUID
    ): AidenBotRoutine {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        return executeRequest(
            "/bots/$botId/routines",
            method = "POST",
            bodyJson = botJson.encodeToString(AidenBotRoutineCreateRequest.serializer(), request),
            idempotencyKey = idempotencyKey,
            retryConnectionFailure = false,
            acceptedStatus = setOf(200, 201),
            botScope = AidenBotPrivateResponseScope.Root("botRoutineCreate")
        ) { bytes ->
            val routine = decodeBotWire(AidenBotRoutine.serializer(), String(bytes, Charsets.UTF_8))
            if (routine.botId != botId) throw AidenRemoteClientException.InvalidResponse()
            routine
        }
    }

    suspend fun updateBotRoutine(
        botId: String,
        routineId: String,
        revision: String,
        update: AidenBotRoutineUpdateRequest
    ): AidenBotRoutine {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        AidenBotWire.validateIdentifier(routineId, "routineId")
        return executeRequest(
            "/bots/$botId/routines/$routineId",
            method = "PATCH",
            ifMatchRevision = revision,
            bodyJson = botJson.encodeToString(AidenBotRoutineUpdateRequest.serializer(), update),
            botScope = AidenBotPrivateResponseScope.Root("botRoutineUpdate")
        ) { bytes ->
            val routine = decodeBotWire(AidenBotRoutine.serializer(), String(bytes, Charsets.UTF_8))
            if (routine.id != routineId || routine.botId != botId) throw AidenRemoteClientException.InvalidResponse()
            routine
        }
    }

    suspend fun deleteBotRoutine(botId: String, routineId: String, revision: String) {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        AidenBotWire.validateIdentifier(routineId, "routineId")
        executeRequest(
            "/bots/$botId/routines/$routineId",
            method = "DELETE",
            ifMatchRevision = revision,
            retryConnectionFailure = false,
            acceptedStatus = setOf(204)
        ) { }
    }

    private fun peerPath(botId:String,exchangeId:String?=null):String {
        AidenPeerWire.id(botId);exchangeId?.let(AidenPeerWire::id)
        return "/bots/$botId/"+(exchangeId?.let{"peer-exchanges/$it"} ?: "peers")
    }
    suspend fun botPeers(botId:String):AidenPeerSettings=executeRequest(peerPath(botId),maximumResponseBytes=AidenPeerWire.PUBLIC_BYTES,
        botScope=AidenBotPrivateResponseScope.Root("botPeers")){bytes->
        AidenPeerWire.decode(AidenPeerSettings.serializer(),String(bytes,Charsets.UTF_8)).also{if(it.botId!=botId)throw AidenRemoteClientException.InvalidResponse()}
    }
    suspend fun botPeerCatalog(botId:String):AidenPeerCatalog=executeRequest(peerPath(botId)+"/catalog",maximumResponseBytes=AidenPeerWire.PUBLIC_BYTES,
        botScope=AidenBotPrivateResponseScope.Root("botPeers")){bytes->
        AidenPeerWire.decode(AidenPeerCatalog.serializer(),String(bytes,Charsets.UTF_8)).also{if(it.botId!=botId)throw AidenRemoteClientException.InvalidResponse()}
    }
    suspend fun mutateBotPeers(request:AidenPeerMutation):AidenPeerMutationResult {
        val body=botJson.encodeToString(AidenPeerMutation.serializer(),request)
        require(body.toByteArray(Charsets.UTF_8).size<=AidenPeerWire.MUTATION_BYTES)
        return executeRequest(peerPath(request.botId),method="POST",bodyJson=body,retryConnectionFailure=false,maximumResponseBytes=AidenPeerWire.PUBLIC_BYTES,
            botScope=AidenBotPrivateResponseScope.Root("botPeers")){bytes->
            AidenPeerWire.decode(AidenPeerMutationResult.serializer(),String(bytes,Charsets.UTF_8)).also{
                if(it.snapshot?.botId?.let{it!=request.botId}==true || it.ok && it.mutationId!=request.mutationId)throw AidenRemoteClientException.InvalidResponse()
            }
        }
    }
    suspend fun botPeerExchanges(botId:String):AidenPeerExchangeList {
        AidenPeerWire.id(botId)
        return executeRequest("/bots/$botId/peer-exchanges",maximumResponseBytes=AidenPeerWire.PUBLIC_BYTES,
            botScope=AidenBotPrivateResponseScope.Root("botPeers")){bytes->
            AidenPeerWire.decode(AidenPeerExchangeList.serializer(),String(bytes,Charsets.UTF_8)).also{if(it.botId!=botId)throw AidenRemoteClientException.InvalidResponse()}
        }
    }
    suspend fun botPeerExchange(botId:String,exchangeId:String):AidenPeerExchange=executeRequest(peerPath(botId,exchangeId),maximumResponseBytes=AidenPeerWire.PUBLIC_BYTES,
        botScope=AidenBotPrivateResponseScope.Root("botPeers")){bytes->
        AidenPeerWire.decode(AidenPeerExchange.serializer(),String(bytes,Charsets.UTF_8)).detail().also{if(it.id!=exchangeId || !it.belongsTo(botId))throw AidenRemoteClientException.InvalidResponse()}
    }
    suspend fun stopBotPeerExchange(request:AidenPeerStopMutation):AidenPeerStopResult {
        val body=botJson.encodeToString(AidenPeerStopMutation.serializer(),request)
        return executeRequest(peerPath(request.botId,request.exchangeId)+"/stop",method="POST",bodyJson=body,retryConnectionFailure=false,maximumResponseBytes=AidenPeerWire.PUBLIC_BYTES,
            botScope=AidenBotPrivateResponseScope.Root("botPeers")){bytes->
            AidenPeerWire.decode(AidenPeerStopResult.serializer(),String(bytes,Charsets.UTF_8)).also{
                if(it.exchange?.let{row->row.id!=request.exchangeId || !row.belongsTo(request.botId)}==true || it.ok && it.mutationId!=request.mutationId)throw AidenRemoteClientException.InvalidResponse()
            }
        }
    }
    suspend fun botPeerEvidence(botId:String,exchange:AidenPeerExchange,kind:AidenOpenWorkEvidenceKind):AidenPeerEvidence {
        require(exchange.belongsTo(botId))
        return executeRequest(peerPath(botId,exchange.id)+"/evidence/"+kind.name.lowercase(),maximumResponseBytes=256*1024,
            botScope=AidenBotPrivateResponseScope.Root("botPeers")){bytes->
            AidenPeerWire.decode(AidenPeerEvidence.serializer(),String(bytes,Charsets.UTF_8)).also{
                val owner=if(kind==AidenOpenWorkEvidenceKind.SOURCE)exchange.sender.botId else exchange.recipient.botId
                if(it.exchangeId!=exchange.id || it.kind!=kind || it.botId!=owner)throw AidenRemoteClientException.InvalidResponse()
            }
        }
    }

    private fun routineModelPath(botId: String, routineId: String? = null): String {
        AidenRoutineModelWire.id(botId); routineId?.let(AidenRoutineModelWire::id)
        return "/bots/$botId/routine-models" + (routineId?.let { "/$it" } ?: "")
    }
    suspend fun botRoutineModelDirectory(botId: String): AidenRoutineModelDirectory = executeRequest(
        routineModelPath(botId), maximumResponseBytes = AidenRoutineModelWire.PUBLIC_BYTES,
        botScope = AidenBotPrivateResponseScope.Root("botRoutineModels")) { bytes ->
        AidenRoutineModelWire.decode(AidenRoutineModelDirectory.serializer(), String(bytes, Charsets.UTF_8)).also {
            if(it.botId != botId) throw AidenRemoteClientException.InvalidResponse()
        }
    }
    suspend fun botRoutineModelSettings(botId: String, routineId: String): AidenRoutineModelSettings = executeRequest(
        routineModelPath(botId,routineId), maximumResponseBytes = AidenRoutineModelWire.PUBLIC_BYTES,
        botScope = AidenBotPrivateResponseScope.Root("botRoutineModels")) { bytes ->
        AidenRoutineModelWire.decode(AidenRoutineModelSettings.serializer(), String(bytes, Charsets.UTF_8)).also {
            if(it.botId != botId || it.routineId != routineId) throw AidenRemoteClientException.InvalidResponse()
        }
    }
    suspend fun botRoutineModelCatalog(botId: String, routineId: String): AidenRoutineModelCatalog = executeRequest(
        routineModelPath(botId,routineId)+"/catalog", maximumResponseBytes = AidenRoutineModelWire.PUBLIC_BYTES,
        botScope = AidenBotPrivateResponseScope.Root("botRoutineModels")) { bytes ->
        AidenRoutineModelWire.decode(AidenRoutineModelCatalog.serializer(), String(bytes, Charsets.UTF_8))
    }
    suspend fun botRoutineModelRuns(botId: String, routineId: String): List<AidenRoutineModelRun> = executeRequest(
        routineModelPath(botId,routineId)+"/runs", maximumResponseBytes = AidenRoutineModelWire.PUBLIC_BYTES,
        botScope = AidenBotPrivateResponseScope.Root("botRoutineModels")) { bytes ->
        AidenRoutineModelWire.runs(AidenRoutineModelWire.decode(kotlinx.serialization.builtins.ListSerializer(AidenRoutineModelRun.serializer()), String(bytes, Charsets.UTF_8)))
    }
    suspend fun saveBotRoutineModel(request: AidenRoutineModelSave): AidenRoutineModelResult {
        val body = botJson.encodeToString(AidenRoutineModelSave.serializer(),request)
        require(body.toByteArray(Charsets.UTF_8).size <= AidenRoutineModelWire.MUTATION_BYTES)
        return executeRequest(routineModelPath(request.botId,request.routineId),method="POST",bodyJson=body,
            retryConnectionFailure=false,maximumResponseBytes=AidenRoutineModelWire.PUBLIC_BYTES,
            botScope=AidenBotPrivateResponseScope.Root("botRoutineModels")) { bytes ->
            AidenRoutineModelWire.decode(AidenRoutineModelResult.serializer(),String(bytes,Charsets.UTF_8)).also {
                if(it.settings?.let { row -> row.botId != request.botId || row.routineId != request.routineId } == true ||
                    it.ok && it.mutationId != request.mutationId) throw AidenRemoteClientException.InvalidResponse()
            }
        }
    }
    suspend fun botRoutineResumeStatus(botId: String): AidenBotResumeStatus {
        AidenRoutineModelWire.id(botId)
        return executeRequest("/bots/$botId/routine-resume-status",maximumResponseBytes=1024,
            botScope=AidenBotPrivateResponseScope.Root("botRoutineModels")) { bytes ->
            AidenRoutineModelWire.decode(AidenBotResumeStatus.serializer(),String(bytes,Charsets.UTF_8))
        }
    }

    private fun openWorkPath(botId: String): String {
        AidenOpenWorkWire.id(botId)
        return "/bots/$botId/open-work"
    }
    suspend fun botOpenWork(botId: String): AidenOpenWorkSnapshot = executeRequest(
        openWorkPath(botId), maximumResponseBytes = 900 * 1024,
        botScope = AidenBotPrivateResponseScope.Root("botOpenWork")
    ) { bytes -> decodeBotWire(AidenOpenWorkSnapshot.serializer(), String(bytes, Charsets.UTF_8)).also {
        if (it.botId != botId) throw AidenRemoteClientException.InvalidResponse()
    } }
    suspend fun mutateBotOpenWork(botId: String, mutation: AidenOpenWorkMutation): AidenOpenWorkResult {
        val body = botJson.encodeToString(AidenOpenWorkMutation.serializer(), mutation)
        AidenOpenWorkWire.check(body.toByteArray(Charsets.UTF_8).size <= 16 * 1024)
        return executeRequest(openWorkPath(botId), method = "POST", bodyJson = body,
            retryConnectionFailure = false, maximumResponseBytes = 900 * 1024,
            botScope = AidenBotPrivateResponseScope.Root("botOpenWorkResult")) { bytes ->
            decodeBotWire(AidenOpenWorkResult.serializer(), String(bytes, Charsets.UTF_8)).also {
                if (it.snapshot?.botId?.let { id -> id != botId } == true || it.ok &&
                    (it.mutationId != mutation.mutationId || it.stop?.mutationId?.let { id -> id != mutation.mutationId } == true ||
                        mutation.id != null && it.itemId?.let { id -> id != mutation.id } == true)) throw AidenRemoteClientException.InvalidResponse()
            }
        }
    }
    suspend fun botOpenWorkEvidence(botId: String, itemId: String, kind: AidenOpenWorkEvidenceKind): AidenOpenWorkEvidence {
        AidenOpenWorkWire.id(itemId)
        val token = if (kind == AidenOpenWorkEvidenceKind.SOURCE) "source" else "result"
        return executeRequest(openWorkPath(botId) + "/$itemId/evidence/$token", maximumResponseBytes = 256 * 1024,
            botScope = AidenBotPrivateResponseScope.Root("botOpenWorkEvidence")) { bytes ->
            decodeBotWire(AidenOpenWorkEvidence.serializer(), String(bytes, Charsets.UTF_8)).also {
                if (it.itemId != itemId || it.kind != kind) throw AidenRemoteClientException.InvalidResponse()
            }
        }
    }

    // Connector watches: all bodies are bounded person-facing DTOs, never connector arguments.
    private fun botWatchPath(botId: String, id: String? = null): String {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        id?.let(AidenBotWatchWire::uuid)
        return "/bots/$botId/watches" + (id?.let { "/$it" } ?: "")
    }

    suspend fun botWatches(botId: String): AidenBotWatchList = executeRequest(
        botWatchPath(botId), botScope = AidenBotPrivateResponseScope.Root("botWatches")
    ) { bytes ->
        decodeBotWire(AidenBotWatchList.serializer(), String(bytes, Charsets.UTF_8)).also { list ->
            if (list.watches.any { it.botId != botId }) throw AidenRemoteClientException.InvalidResponse()
        }
    }

    suspend fun botWatchSources(botId: String): AidenBotWatchSourceList = executeRequest(
        botWatchPath(botId) + "/sources", method = "POST", bodyJson = "{}", retryConnectionFailure = false,
        botScope = AidenBotPrivateResponseScope.Root("botWatchSources")
    ) { bytes -> decodeBotWire(AidenBotWatchSourceList.serializer(), String(bytes, Charsets.UTF_8)) }

    suspend fun saveBotWatch(botId: String, id: String?, request: AidenBotWatchSaveRequest): AidenBotWatch {
        if ((id == null && (request.sourceChoiceId == null || request.expectedRevision != null)) ||
            (id != null && request.expectedRevision == null)) throw AidenBotContractException.InvalidField("watch.revision")
        return executeRequest(
            botWatchPath(botId, id), method = if (id == null) "POST" else "PATCH",
            bodyJson = botJson.encodeToString(AidenBotWatchSaveRequest.serializer(), request),
            retryConnectionFailure = false, acceptedStatus = setOf(200, 201),
            botScope = AidenBotPrivateResponseScope.Root("botWatch")
        ) { bytes ->
            decodeBotWire(AidenBotWatch.serializer(), String(bytes, Charsets.UTF_8)).also {
                if (it.botId != botId || it.id != (id ?: request.mutationId)) throw AidenRemoteClientException.InvalidResponse()
            }
        }
    }

    suspend fun enableBotWatch(botId: String, id: String, request: AidenBotWatchMutation): AidenBotWatch {
        if (request.enabled == null) throw AidenBotContractException.InvalidField("enabled")
        return executeRequest(
            botWatchPath(botId, id) + "/enabled", method = "POST",
            bodyJson = botJson.encodeToString(AidenBotWatchMutation.serializer(), request), retryConnectionFailure = false,
            botScope = AidenBotPrivateResponseScope.Root("botWatch")
        ) { bytes -> decodeBotWire(AidenBotWatch.serializer(), String(bytes, Charsets.UTF_8)).also {
            if (it.id != id || it.botId != botId) throw AidenRemoteClientException.InvalidResponse()
        } }
    }

    suspend fun deleteBotWatch(botId: String, id: String, request: AidenBotWatchMutation): AidenBotWatchRemoval = executeRequest(
        botWatchPath(botId, id), method = "DELETE",
        bodyJson = botJson.encodeToString(AidenBotWatchMutation.serializer(), request), retryConnectionFailure = false,
        botScope = AidenBotPrivateResponseScope.Root("botWatchRemoval")
    ) { bytes -> decodeBotWire(AidenBotWatchRemoval.serializer(), String(bytes, Charsets.UTF_8)).also {
        if (it.id != id) throw AidenRemoteClientException.InvalidResponse()
    } }

    suspend fun testBotWatch(botId: String, request: AidenBotWatchTestRequest): AidenBotWatchTestResult = executeRequest(
        botWatchPath(botId) + "/test", method = "POST", bodyJson = botJson.encodeToString(AidenBotWatchTestRequest.serializer(), request),
        retryConnectionFailure = false, botScope = AidenBotPrivateResponseScope.Root("botWatchTest")
    ) { bytes -> decodeBotWire(AidenBotWatchTestResult.serializer(), String(bytes, Charsets.UTF_8)) }

    suspend fun runBotWatch(botId: String, id: String, request: AidenBotWatchMutation): AidenBotWatchRunResult = executeRequest(
        botWatchPath(botId, id) + "/run", method = "POST", bodyJson = botJson.encodeToString(AidenBotWatchMutation.serializer(), request),
        retryConnectionFailure = false, acceptedStatus = setOf(200, 202), botScope = AidenBotPrivateResponseScope.Root("botWatchRun")
    ) { bytes -> decodeBotWire(AidenBotWatchRunResult.serializer(), String(bytes, Charsets.UTF_8)).also {
        if (it.id != id) throw AidenRemoteClientException.InvalidResponse()
    } }

    // --- Revision 25: connection requests (`bot-connection-requests-v1`) ---

    suspend fun requestBotConnection(
        botId: String,
        pluginId: String,
        idempotencyKey: UUID
    ): AidenBotConnectionRequestReceipt {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        return executeRequest(
            "/bots/$botId/connection-requests",
            method = "POST",
            bodyJson = botJson.encodeToString(AidenBotConnectionRequest.serializer(), AidenBotConnectionRequest(pluginId)),
            idempotencyKey = idempotencyKey,
            retryConnectionFailure = false,
            acceptedStatus = setOf(200, 202),
            botScope = AidenBotPrivateResponseScope.Root("botConnectionRequest")
        ) { bytes ->
            val receipt = decodeBotWire(AidenBotConnectionRequestReceipt.serializer(), String(bytes, Charsets.UTF_8))
            if (receipt.pluginId != pluginId) throw AidenRemoteClientException.InvalidResponse()
            receipt
        }
    }

    // --- Revision 25: starter presets (`bot-presets-v1`) ---

    suspend fun botPresets(): AidenBotPresetList = executeRequest(
        "/bot-presets",
        botScope = AidenBotPrivateResponseScope.Root("botPresets")
    ) { bytes ->
        decodeBotWire(AidenBotPresetList.serializer(), String(bytes, Charsets.UTF_8))
    }

    /**
     * Idempotent per preset on the host; `200` whether or not this call made the Bot. Revision 61
     * (`bot:templates`): [version] is the template version the detail showed, and another one is
     * `409 revision_conflict`.
     */
    suspend fun createBotFromPreset(presetId: String, idempotencyKey: UUID, version: Int? = null): AidenBotPresetCreateResult = executeRequest(
        "/bots/from-preset",
        method = "POST",
        bodyJson = botJson.encodeToString(AidenBotPresetCreateRequest.serializer(), AidenBotPresetCreateRequest(presetId, version)),
        idempotencyKey = idempotencyKey,
        retryConnectionFailure = false,
        acceptedStatus = setOf(200, 201),
        botScope = AidenBotPrivateResponseScope.Root("botPresetCreate")
    ) { bytes ->
        decodeBotWire(AidenBotPresetCreateResult.serializer(), String(bytes, Charsets.UTF_8))
    }

    // --- Revision 61: Bot UX simplification (`bot:settings-changes`, `bot:suggestions`, `approvals:settings`) ---

    private fun botUxPath(botId: String, kind: String, itemId: String, action: String): String {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        require(BOT_UX_ITEM_ID.matches(itemId)) { "Invalid $kind id" }
        return "/bots/$botId/$kind/$itemId/$action"
    }

    /** Apply or Dismiss a held settings change, or Undo an applied one. */
    suspend fun respondToBotSettingsChange(
        botId: String,
        changeId: String,
        decision: AidenBotSettingsChangeDecision
    ): AidenBotSettingsChangeRespondResult = executeRequest(
        botUxPath(botId, "settings-changes", changeId, "respond"),
        method = "POST",
        bodyJson = botJson.encodeToString(AidenBotSettingsChangeRespondRequest.serializer(), AidenBotSettingsChangeRespondRequest(decision)),
        retryConnectionFailure = false,
        botScope = AidenBotPrivateResponseScope.Root("botSettingsChange")
    ) { bytes ->
        decodeBotWire(AidenBotSettingsChangeRespondResult.serializer(), String(bytes, Charsets.UTF_8))
            .also { if (it.changeId != changeId) throw AidenRemoteClientException.InvalidResponse() }
    }

    suspend fun respondToBotSkillProposal(
        botId: String,
        proposalId: String,
        decision: AidenBotSkillProposalDecision
    ): AidenBotSkillProposalRespondResult = executeRequest(
        botUxPath(botId, "skill-proposals", proposalId, "respond"),
        method = "POST",
        bodyJson = botJson.encodeToString(AidenBotSkillProposalRespondRequest.serializer(), AidenBotSkillProposalRespondRequest(decision)),
        retryConnectionFailure = false,
        botScope = AidenBotPrivateResponseScope.Root("botSuggestion")
    ) { bytes ->
        decodeBotWire(AidenBotSkillProposalRespondResult.serializer(), String(bytes, Charsets.UTF_8))
            .also { if (it.proposalId != proposalId) throw AidenRemoteClientException.InvalidResponse() }
    }

    suspend fun respondToBotLesson(
        botId: String,
        lessonId: String,
        decision: AidenBotLessonDecision
    ): AidenBotLessonRespondResult = executeRequest(
        botUxPath(botId, "lessons", lessonId, "respond"),
        method = "POST",
        bodyJson = botJson.encodeToString(AidenBotLessonRespondRequest.serializer(), AidenBotLessonRespondRequest(decision)),
        retryConnectionFailure = false,
        botScope = AidenBotPrivateResponseScope.Root("botSuggestion")
    ) { bytes ->
        decodeBotWire(AidenBotLessonRespondResult.serializer(), String(bytes, Charsets.UTF_8))
            .also { if (it.lessonId != lessonId) throw AidenRemoteClientException.InvalidResponse() }
    }

    /** Undo on a Learned line: retires the lesson. */
    suspend fun removeBotLesson(botId: String, lessonId: String): AidenBotLessonRespondResult = executeRequest(
        botUxPath(botId, "lessons", lessonId, "remove"),
        method = "POST",
        bodyJson = "{}",
        retryConnectionFailure = false,
        botScope = AidenBotPrivateResponseScope.Root("botSuggestion")
    ) { bytes ->
        decodeBotWire(AidenBotLessonRespondResult.serializer(), String(bytes, Charsets.UTF_8))
            .also { if (it.lessonId != lessonId || it.status != AidenBotLessonStatus.RETIRED) throw AidenRemoteClientException.InvalidResponse() }
    }

    /** Undo on "Tidied memory". */
    suspend fun undoBotLearning(botId: String, changeId: String): AidenBotLearningUndoResult = executeRequest(
        botUxPath(botId, "learning", changeId, "undo"),
        method = "POST",
        bodyJson = "{}",
        retryConnectionFailure = false,
        botScope = AidenBotPrivateResponseScope.Root("botSuggestion")
    ) { bytes ->
        decodeBotWire(AidenBotLearningUndoResult.serializer(), String(bytes, Charsets.UTF_8))
            .also { if (it.changeId != changeId || !it.undone) throw AidenRemoteClientException.InvalidResponse() }
    }

    suspend fun approvalMode(): AidenApprovalModeView = executeRequest("/approvals/mode") { bytes ->
        botUxParse { AidenApprovalModeView.parse(json.parseToJsonElement(String(bytes, Charsets.UTF_8))) }
    }

    /** `PUT /approvals/mode` with exactly `{mode}`; returns the mode as it now is. */
    suspend fun setApprovalMode(mode: AidenApprovalMode): AidenApprovalModeView = executeRequest(
        "/approvals/mode",
        method = "PUT",
        bodyJson = AidenApprovalModeView.request(mode).toString(),
        retryConnectionFailure = false
    ) { bytes ->
        botUxParse { AidenApprovalModeView.parse(json.parseToJsonElement(String(bytes, Charsets.UTF_8))) }
    }

    suspend fun approvalRules(): AidenApprovalRulesView = executeRequest("/approvals/rules") { bytes ->
        botUxParse { AidenApprovalRulesView.parse(json.parseToJsonElement(String(bytes, Charsets.UTF_8))) }
    }

    suspend fun approvalRulePicker(): List<AidenApprovalRulePickerOption> = executeRequest("/approvals/rules/picker") { bytes ->
        botUxParse { AidenApprovalRulePickerOption.parseList(json.parseToJsonElement(String(bytes, Charsets.UTF_8))) }
    }

    suspend fun addApprovalRule(target: JsonObject, decision: AidenApprovalRuleDecision): AidenApprovalRulesView =
        approvalRulesWrite("/approvals/rules", AidenApprovalRulesView.addRequest(target, decision))

    suspend fun changeApprovalRule(ref: JsonObject, decision: AidenApprovalRuleDecision): AidenApprovalRulesView =
        approvalRulesWrite("/approvals/rules/change", AidenApprovalRulesView.changeRequest(ref, decision))

    suspend fun removeApprovalRule(ref: JsonObject): AidenApprovalRulesView =
        approvalRulesWrite("/approvals/rules/remove", AidenApprovalRulesView.removeRequest(ref))

    private suspend fun approvalRulesWrite(path: String, body: JsonObject): AidenApprovalRulesView = executeRequest(
        path,
        method = "POST",
        bodyJson = body.toString(),
        retryConnectionFailure = false
    ) { bytes ->
        botUxParse { AidenApprovalRulesView.parse(json.parseToJsonElement(String(bytes, Charsets.UTF_8))) }
    }

    private inline fun <T> botUxParse(parse: () -> T): T = try {
        parse()
    } catch (_: AidenBotUxContractException) {
        throw AidenRemoteClientException.InvalidResponse()
    }

    // --- Revision 27: memory (`bot-memory-v1`) ---

    suspend fun botAllowed(botId: String, cursor: String? = null): AidenBotAllowedList {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        require(cursor == null || AidenBotAllowedList.validCursor(cursor))
        val query = cursor?.let { "?cursor=$it" } ?: ""
        return executeRequest("/bots/$botId/allowed$query", botScope = AidenBotPrivateResponseScope.Root("botAllowed")) { bytes ->
            val view = AidenBotAllowedList.parse(json.parseToJsonElement(String(bytes, Charsets.UTF_8)))
            if (view.botId != botId) throw AidenRemoteClientException.InvalidResponse()
            view
        }
    }
    suspend fun removeBotAllowed(botId: String, entryId: String): AidenBotAllowedList {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        require(AidenBotAllowedList.validId(entryId))
        return executeRequest("/bots/$botId/allowed/$entryId/remove", method = "POST", retryConnectionFailure = false,
            bodyJson = "{}", botScope = AidenBotPrivateResponseScope.Root("botAllowed")) { bytes ->
            val view = AidenBotAllowedList.parse(json.parseToJsonElement(String(bytes, Charsets.UTF_8)))
            if (view.botId != botId) throw AidenRemoteClientException.InvalidResponse()
            view
        }
    }

    suspend fun botMemory(botId: String): AidenBotMemory {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        return executeRequest(
            "/bots/$botId/memory",
            botScope = AidenBotPrivateResponseScope.Root("botMemory")
        ) { bytes ->
            val view = decodeBotWire(AidenBotMemory.serializer(), String(bytes, Charsets.UTF_8))
            if (view.botId != botId) throw AidenRemoteClientException.InvalidResponse()
            view
        }
    }

    /**
     * One person edit. A failed edit answers with an error and no view (`memory_entry_not_found`,
     * `memory_over_budget`, `memory_blocked`, `invalid_request`): refetch [botMemory] after it.
     */
    suspend fun editBotMemory(botId: String, edit: AidenBotMemoryEdit, idempotencyKey: UUID): AidenBotMemory {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        return executeRequest(
            "/bots/$botId/memory/edits",
            method = "POST",
            bodyJson = botJson.encodeToString(AidenBotMemoryEditRequest.serializer(), AidenBotMemoryEditRequest(edit)),
            idempotencyKey = idempotencyKey,
            retryConnectionFailure = false,
            acceptedStatus = setOf(200),
            botScope = AidenBotPrivateResponseScope.Root("botMemoryEdit")
        ) { bytes ->
            val response = decodeBotWire(AidenBotMemoryEditResponse.serializer(), String(bytes, Charsets.UTF_8))
            if (response.view.botId != botId) throw AidenRemoteClientException.InvalidResponse()
            response.view
        }
    }

    // --- Revision 27: proactivity (`bot-proactive-v1`) ---

    /** Adds or declines a routine the Bot suggested. A repeated answer returns the settled status. */
    suspend fun respondToBotRoutineProposal(
        botId: String,
        proposalId: String,
        decision: AidenBotRoutineProposalDecision,
        idempotencyKey: UUID
    ): AidenBotRoutineProposalRespondResult {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        AidenBotSessionWire.validateProposalId(proposalId, "proposalId")
        return executeRequest(
            "/bots/$botId/routine-proposals/$proposalId/respond",
            method = "POST",
            bodyJson = botJson.encodeToString(
                AidenBotRoutineProposalRespondRequest.serializer(),
                AidenBotRoutineProposalRespondRequest(decision)
            ),
            idempotencyKey = idempotencyKey,
            retryConnectionFailure = false,
            acceptedStatus = setOf(200),
            botScope = AidenBotPrivateResponseScope.Root("botRoutineProposalRespond")
        ) { bytes ->
            decodeBotWire(AidenBotRoutineProposalRespondResult.serializer(), String(bytes, Charsets.UTF_8))
        }
    }

    /** The daily check-in suggestion; an empty list once the Bot has any routine. */
    suspend fun botRoutineSuggestions(botId: String): AidenBotRoutineSuggestionList {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        return executeRequest(
            "/bots/$botId/routine-suggestions",
            botScope = AidenBotPrivateResponseScope.Root("botRoutineSuggestions")
        ) { bytes ->
            decodeBotWire(AidenBotRoutineSuggestionList.serializer(), String(bytes, Charsets.UTF_8))
        }
    }

    /** Finished Bot routine runs to post as local notifications; pass the previous `now` as [since]. */
    suspend fun botRoutineNotifications(since: Instant? = null): AidenBotRoutineNotificationList {
        val query = since?.let {
            // Its `:` stays literal, so Macs before revision 41 read it too.
            "?since=" + AidenHostQuery.value(InstantIso8601Serializer.millisecondFormat.format(it))
        } ?: ""
        return executeRequest(
            "/bots/routine-notifications$query",
            botScope = AidenBotPrivateResponseScope.Root("botRoutineNotifications")
        ) { bytes ->
            decodeBotWire(AidenBotRoutineNotificationList.serializer(), String(bytes, Charsets.UTF_8))
        }
    }

    suspend fun botConversations(
        spec: AidenBotConversationQuery
    ): AidenBotConversationPage {
        val params = mutableListOf<String>()
        if (spec.cursor != null) params.add("cursor=${AidenHostQuery.value(spec.cursor)}")
        if (spec.query != null) params.add("query=${AidenHostQuery.value(spec.query)}")
        if (spec.botId != null) params.add("botId=${AidenHostQuery.value(spec.botId)}")
        if (spec.limit != null) params.add("limit=${spec.limit}")
        val queryString = if (params.isNotEmpty()) "?${params.joinToString("&")}" else ""

        return executeRequest(
            "/bot-conversations$queryString",
            botScope = AidenBotPrivateResponseScope.Root("botConversations")
        ) { bytes ->
            val page = json.decodeFromString<AidenBotConversationPage>(String(bytes, Charsets.UTF_8))
            if (spec.botId != null && !page.conversations.all { it.botId == spec.botId }) {
                throw AidenRemoteClientException.InvalidResponse()
            }
            page
        }
    }

    suspend fun botConversations(
        botId: String? = null,
        cursor: String? = null,
        query: String? = null,
        limit: Int? = null
    ): AidenBotConversationPage = botConversations(
        AidenBotConversationQuery(cursor = cursor, query = query, botId = botId, limit = limit)
    )

    suspend fun createBotChat(
        botId: String,
        request: AidenBotChatCreateRequest = AidenBotChatCreateRequest(),
        idempotencyKey: UUID = UUID.randomUUID()
    ): AidenChat = executeRequest(
        "/bots/$botId/chats",
        method = "POST",
        bodyJson = json.encodeToString(request),
        idempotencyKey = idempotencyKey,
        acceptedStatus = setOf(201),
        botScope = AidenBotPrivateResponseScope.Root("botChatCreate")
    ) { bytes ->
        val resp = json.decodeFromString<AidenBotChatCreateResponse>(String(bytes, Charsets.UTF_8))
        if (resp.chat.botId != botId) throw AidenRemoteClientException.InvalidResponse()
        resp.chat
    }

    suspend fun botCapabilityCatalog(botId: String? = null): AidenBotCapabilityCatalog {
        botId?.let { AidenBotWire.validateIdentifier(it, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH) }
        val query = if (botId != null) "?botId=$botId" else ""
        return executeRequest(
            "/bot-capabilities$query",
            botScope = AidenBotPrivateResponseScope.Root("botCapabilityCatalog")
        ) { bytes ->
            decodeBotWire(AidenBotCapabilityCatalog.serializer(), String(bytes, Charsets.UTF_8))
        }
    }

    suspend fun updateBotAccess(
        botId: String,
        revision: String,
        update: AidenBotAccessUpdate
    ): AidenBotAccessView = executeRequest(
        "/bots/$botId/capabilities",
        method = "PATCH",
        ifMatchRevision = revision,
        bodyJson = json.encodeToString(update),
        botScope = AidenBotPrivateResponseScope.Root("botPolicy")
    ) { bytes ->
        val resp = json.decodeFromString<AidenBotAccessView>(String(bytes, Charsets.UTF_8))
        if (resp.botId != botId) throw AidenRemoteClientException.InvalidResponse()
        resp
    }

    suspend fun botConversationFiles(chatId: String): AidenWorkspaceFileIndex {
        AidenBotWire.validateIdentifier(chatId, "chatId", AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH)
        return executeRequest(
            "/bot-conversations/$chatId/files",
            maximumResponseBytes = AidenRemoteProtocol.MAX_FILE_JSON_BODY_BYTES
        ) { bytes ->
            val index = strictContractDecode {
                strictJsonParser.decodeFromString<AidenWorkspaceFileIndex>(String(bytes, Charsets.UTF_8))
            }
            AidenWorkspaceEnvironmentValidation.validated(index)
        }
    }

    suspend fun botConversationFile(chatId: String, fileId: String): AidenWorkspaceFileDocument {
        AidenBotWire.validateIdentifier(chatId, "chatId", AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH)
        validateOpaqueFileIdentifier(fileId)
        return executeRequest(
            "/bot-conversations/$chatId/files/$fileId",
            maximumResponseBytes = AidenRemoteProtocol.MAX_FILE_JSON_BODY_BYTES
        ) { bytes ->
            val doc = strictContractDecode {
                strictJsonParser.decodeFromString<AidenWorkspaceFileDocument>(String(bytes, Charsets.UTF_8))
            }
            AidenWorkspaceEnvironmentValidation.validated(doc, fileId)
        }
    }

    /** `PUT /bot-conversations/{chatId}/files/{fileId}` guarded by [expectedVersion]. */
    suspend fun writeBotConversationFile(
        chatId: String,
        fileId: String,
        content: String,
        expectedVersion: String
    ): AidenWorkspaceFileDocument {
        AidenBotWire.validateIdentifier(chatId, "chatId", AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH)
        validateOpaqueFileIdentifier(fileId)
        validateRevisionHeader(expectedVersion)
        return executeRequest(
            "/bot-conversations/$chatId/files/$fileId",
            method = "PUT",
            bodyJson = json.encodeToString(AidenWorkspaceFileWriteRequest(content = content, expectedVersion = expectedVersion)),
            maximumResponseBytes = AidenRemoteProtocol.MAX_FILE_JSON_BODY_BYTES
        ) { bytes ->
            val doc = strictContractDecode {
                strictJsonParser.decodeFromString<AidenWorkspaceFileDocument>(String(bytes, Charsets.UTF_8))
            }
            AidenWorkspaceEnvironmentValidation.validated(doc, fileId)
        }
    }

    suspend fun putBotAvatar(
        botId: String,
        revision: String,
        upload: AidenBotAvatarUpload,
        idempotencyKey: UUID = UUID.randomUUID()
    ): AidenBotAvatarAsset = executeRequest(
        "/bots/$botId/avatar",
        method = "PUT",
        ifMatchRevision = revision,
        idempotencyKey = idempotencyKey,
        bodyJson = json.encodeToString(upload),
        botScope = AidenBotPrivateResponseScope.Root("botAvatarMetadata")
    ) { bytes -> decode(bytes) }

    suspend fun deleteBotAvatar(botId: String, revision: String): AidenBotDetail = executeRequest(
        "/bots/$botId/avatar",
        method = "DELETE",
        ifMatchRevision = revision,
        botScope = AidenBotPrivateResponseScope.Root("botDetail")
    ) { bytes ->
        val detail = json.decodeFromString<AidenBotDetail>(String(bytes, Charsets.UTF_8))
        if (detail.id != botId) throw AidenRemoteClientException.InvalidResponse()
        detail
    }

    suspend fun botAvatar(botId: String, assetRevision: String): AidenBotAvatarContent = withContext(Dispatchers.IO) {
        if (credential.isNullOrEmpty()) throw AidenRemoteClientException.MissingCredential
        val url = "$endpoint/bots/$botId/avatar/$assetRevision"
        val request = Request.Builder()
            .url(url)
            .addHeader("Aiden-Protocol-Version", "1")
            .addHeader("Accept", "image/png")
            .addHeader("Authorization", "Bearer $credential")
            .get()
            .build()

        val response = httpClient.newCall(request).await()
        val bytes = response.body?.bytes() ?: ByteArray(0)
        if (!response.isSuccessful) {
            throw parseError(response.code, bytes, AidenRetryAfter.parseHeader(response.header("Retry-After")))
        }

        val contentType = response.header("Content-Type")?.split(";")?.firstOrNull()?.trim()?.lowercase()
        val cacheControl = response.header("Cache-Control")?.lowercase()
        val nosniff = response.header("X-Content-Type-Options")?.lowercase()

        if (contentType != "image/png" || cacheControl != "no-store" || nosniff != "nosniff") {
            throw AidenRemoteClientException.InvalidResponse()
        }

        AidenBotAvatarContent(data = bytes, assetRevision = assetRevision)
    }

    /**
     * Revision 45 (`bot:images`): the bytes of an image the Bot shared, read while it is in the
     * Bot's current conversation. Only PNG or JPEG with `no-store` and `nosniff`, at most the
     * Mac's inline image limit, is accepted.
     */
    suspend fun botSessionImage(botId: String, entryId: String): ByteArray = withContext(Dispatchers.IO) {
        if (!AidenBotWire.isSafeIdentifier(botId) || !AidenBotWire.isSafeIdentifier(entryId) ||
            botId.isEmpty() || entryId.isEmpty() ||
            entryId.length > AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH || botId.length > AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH
        ) {
            throw AidenRemoteClientException.InvalidResponse()
        }
        if (credential.isNullOrEmpty()) throw AidenRemoteClientException.MissingCredential
        val request = Request.Builder()
            .url("$endpoint/bots/$botId/session/images/$entryId")
            .addHeader("Aiden-Protocol-Version", "1")
            .addHeader("Accept", "image/png, image/jpeg")
            .addHeader("Authorization", "Bearer $credential")
            .get()
            .build()
        httpClient.newCall(request).await().use { response ->
            if (!response.isSuccessful) {
                val bytes = try { response.body.readBounded(1_048_576) } catch (_: Exception) { ByteArray(0) }
                throw parseError(response.code, bytes, AidenRetryAfter.parseHeader(response.header("Retry-After")))
            }
            val contentType = response.header("Content-Type")?.split(";")?.firstOrNull()?.trim()?.lowercase()
            if (contentType !in AidenBotSessionWire.SHARED_IMAGE_MIME_TYPES ||
                response.header("Cache-Control")?.lowercase() != "no-store" ||
                response.header("X-Content-Type-Options")?.lowercase() != "nosniff"
            ) {
                throw AidenRemoteClientException.InvalidResponse()
            }
            val bytes = try {
                response.body.readBounded(AidenBotSessionWire.MAX_SHARED_IMAGE_BYTES)
            } catch (_: ResponseBodyLimitExceededException) {
                throw AidenRemoteClientException.InvalidResponse()
            }
            if (bytes.isEmpty()) throw AidenRemoteClientException.InvalidResponse()
            bytes
        }
    }

    // --- Scheduled Tasks ---
    suspend fun scheduledTasks(): List<AidenScheduledTask> = executeRequest("/scheduled-tasks") { bytes ->
        val resp = json.decodeFromString<ScheduledTaskListResponse>(String(bytes, Charsets.UTF_8))
        AidenScheduledTaskValidation.tasks(resp.tasks)
    }

    private fun isValidScheduledTaskId(id: String): Boolean =
        SCHEDULED_TASK_ID.matches(id) && id != "." && id != ".."

    suspend fun scheduledTask(id: String): AidenScheduledTask {
        if (!isValidScheduledTaskId(id)) throw AidenRemoteClientException.InvalidResponse()
        return executeRequest(
            "/scheduled-tasks/$id"
        ) { bytes ->
            val task = decodeScheduledTask(bytes)
            if (task.id != id) throw AidenRemoteClientException.InvalidResponse()
            task
        }
    }

    suspend fun createScheduledTask(
        mutation: AidenScheduledTaskMutation,
        idempotencyKey: UUID = UUID.randomUUID()
    ): AidenScheduledTask = executeRequest(
        "/scheduled-tasks",
        method = "POST",
        bodyJson = json.encodeToString(AidenScheduledTaskMutation.serializer(), mutation),
        idempotencyKey = idempotencyKey,
        acceptedStatus = setOf(201)
    ) { bytes -> decodeScheduledTask(bytes) }

    suspend fun updateScheduledTask(
        id: String,
        revision: String,
        mutation: AidenScheduledTaskMutation
    ): AidenScheduledTask {
        if (!isValidScheduledTaskId(id)) throw AidenRemoteClientException.InvalidResponse()
        validateRevisionHeader(revision)
        return executeRequest(
            "/scheduled-tasks/$id",
            method = "PATCH",
            bodyJson = json.encodeToString(AidenScheduledTaskMutation.serializer(), mutation),
            ifMatchRevision = revision
        ) { bytes ->
            val saved = decodeScheduledTask(bytes)
            if (saved.id != id) throw AidenRemoteClientException.InvalidResponse()
            saved
        }
    }

    /** `POST /scheduled-tasks/preview`: next [count] (clamped to 1...20) run times in [timezone]. */
    suspend fun previewSchedule(cron: String, timezone: String, count: Int = 3): List<Instant> {
        val request = AidenScheduledPreviewRequest(cron = cron, timezone = timezone, count = count.coerceIn(1, 20))
        return executeRequest(
            "/scheduled-tasks/preview",
            method = "POST",
            bodyJson = json.encodeToString(AidenScheduledPreviewRequest.serializer(), request)
        ) { bytes ->
            val preview = strictContractDecode {
                strictJsonParser.decodeFromString<AidenScheduledPreview>(String(bytes, Charsets.UTF_8))
            }
            if (preview.dates.size > 20) throw AidenRemoteClientException.InvalidResponse()
            preview.dates
        }
    }

    /** `GET /scheduled-tasks/scripts`: server-inventoried scripts without paths. */
    suspend fun scheduledScripts(workspaceId: String? = null): List<AidenScheduledScript> {
        val query = workspaceId?.let { "?workspaceId=${AidenHostQuery.value(it)}" } ?: ""
        return executeRequest("/scheduled-tasks/scripts$query") { bytes ->
            val resp = strictContractDecode {
                strictJsonParser.decodeFromString<ScheduledScriptListResponse>(String(bytes, Charsets.UTF_8))
            }
            if (resp.scripts.size > 4_000 ||
                resp.scripts.any { script ->
                    !script.id.startsWith("script_") ||
                        script.id.codePointCount(0, script.id.length) != 50 ||
                        script.name.isEmpty()
                }
            ) {
                throw AidenRemoteClientException.InvalidResponse()
            }
            resp.scripts
        }
    }

    /** `GET /scheduled-tasks/mcp-servers`: enabled MCP server IDs and display names only. */
    suspend fun scheduledMcpServers(): List<AidenScheduledMcpServer> = executeRequest(
        "/scheduled-tasks/mcp-servers"
    ) { bytes ->
        val resp = strictContractDecode {
            strictJsonParser.decodeFromString<ScheduledMcpServerListResponse>(String(bytes, Charsets.UTF_8))
        }
        if (resp.servers.size > 4_000 ||
            resp.servers.any { server ->
                server.id.isEmpty() || server.id.codePointCount(0, server.id.length) > 256 ||
                    server.name.isEmpty() || server.name.codePointCount(0, server.name.length) > 256
            } ||
            resp.servers.map { it.id }.toSet().size != resp.servers.size
        ) {
            throw AidenRemoteClientException.InvalidResponse()
        }
        resp.servers
    }

    suspend fun scheduledSettings(): AidenScheduledSettings = executeRequest("/scheduled-tasks/settings") { bytes ->
        json.decodeFromString<AidenScheduledSettings>(String(bytes, Charsets.UTF_8))
    }

    suspend fun updateScheduledSettings(
        revision: String,
        mutation: AidenScheduledSettingsMutation
    ): AidenScheduledSettings = executeRequest(
        "/scheduled-tasks/settings",
        method = "PATCH",
        bodyJson = json.encodeToString(AidenScheduledSettingsMutation.serializer(), mutation),
        ifMatchRevision = revision
    ) { bytes ->
        json.decodeFromString<AidenScheduledSettings>(String(bytes, Charsets.UTF_8))
    }

    // --- Revision 75: Mobile Push Registration ---
    @kotlinx.serialization.Serializable
    data class PushPreferencesRequest(
        val needsAnswer: Boolean,
        val responseReady: Boolean,
        val runFailed: Boolean,
        val botNeedsMe: Boolean,
        val scheduledTasks: Boolean,
        val showMessageText: Boolean
    )

    @kotlinx.serialization.Serializable
    data class AndroidPushRegistrationRequest(
        val platform: String = "android",
        val token: String,
        val previewKey: String,
        val preferences: PushPreferencesRequest
    )

    @kotlinx.serialization.Serializable
    data class PushRegistrationResponse(
        val enabled: Boolean,
        val pairing: String,
        val updatedAt: String
    )

    @kotlinx.serialization.Serializable
    data class PushDisableResponse(val enabled: Boolean)

    @kotlinx.serialization.Serializable
    data class PushTestResponse(val queued: Boolean)

    suspend fun registerPush(
        request: AndroidPushRegistrationRequest,
        idempotencyKey: UUID = UUID.randomUUID()
    ): PushRegistrationResponse = executeRequest(
        "/device/push",
        method = "PUT",
        bodyJson = json.encodeToString(AndroidPushRegistrationRequest.serializer(), request),
        idempotencyKey = idempotencyKey
    ) { bytes ->
        json.decodeFromString(PushRegistrationResponse.serializer(), String(bytes, Charsets.UTF_8))
    }

    suspend fun unregisterPush(
        idempotencyKey: UUID = UUID.randomUUID()
    ): PushDisableResponse = executeRequest(
        "/device/push",
        method = "DELETE",
        idempotencyKey = idempotencyKey
    ) { bytes ->
        json.decodeFromString(PushDisableResponse.serializer(), String(bytes, Charsets.UTF_8))
    }

    suspend fun sendTestPush(
        idempotencyKey: UUID = UUID.randomUUID()
    ): PushTestResponse = executeRequest(
        "/device/push/test",
        method = "POST",
        idempotencyKey = idempotencyKey,
        acceptedStatus = setOf(202)
    ) { bytes ->
        json.decodeFromString(PushTestResponse.serializer(), String(bytes, Charsets.UTF_8))
    }

    suspend fun removeScheduledTask(id: String, revision: String) =
        executeRequest<Unit>(
            "/scheduled-tasks/$id",
            method = "DELETE",
            ifMatchRevision = revision,
            acceptedStatus = setOf(204)
        ) { _ -> Unit }

    suspend fun pauseScheduledTask(
        id: String,
        revision: String,
        idempotencyKey: UUID = UUID.randomUUID()
    ): AidenScheduledTask = executeRequest(
        "/scheduled-tasks/$id/pause",
        method = "POST",
        ifMatchRevision = revision,
        idempotencyKey = idempotencyKey,
        acceptedStatus = setOf(202)
    ) { bytes ->
        decodeScheduledTask(bytes)
    }

    suspend fun resumeScheduledTask(
        id: String,
        revision: String,
        idempotencyKey: UUID = UUID.randomUUID()
    ): AidenScheduledTask = executeRequest(
        "/scheduled-tasks/$id/resume",
        method = "POST",
        ifMatchRevision = revision,
        idempotencyKey = idempotencyKey,
        acceptedStatus = setOf(202)
    ) { bytes ->
        decodeScheduledTask(bytes)
    }

    suspend fun runScheduledTask(
        id: String,
        revision: String,
        idempotencyKey: UUID = UUID.randomUUID()
    ): AidenScheduledRunAccepted = executeRequest(
        "/scheduled-tasks/$id/run",
        method = "POST",
        ifMatchRevision = revision,
        idempotencyKey = idempotencyKey,
        acceptedStatus = setOf(202)
    ) { bytes -> decode(bytes) }

    suspend fun scheduledRuns(taskId: String): List<AidenScheduledRun> = executeRequest(
        "/scheduled-tasks/$taskId/runs"
    ) { bytes ->
        val resp = json.decodeFromString<ScheduledRunListResponse>(String(bytes, Charsets.UTF_8))
        AidenScheduledTaskValidation.runs(resp.runs, taskId)
    }

    suspend fun scheduledRunNotifications(since: Instant? = null): AidenScheduledRunNotificationFeed {
        val query = since?.let { "?since=${it.toEpochMilli()}" } ?: ""
        return executeRequest("/scheduled-tasks/notifications$query") { bytes ->
            val resp = json.decodeFromString<ScheduledRunNotificationListResponse>(String(bytes, Charsets.UTF_8))
            if (resp.now < 0) throw AidenRemoteClientException.InvalidResponse()
            AidenScheduledRunNotificationFeed(
                AidenScheduledTaskValidation.notifications(resp.notifications),
                Instant.ofEpochMilli(resp.now)
            )
        }
    }

    suspend fun readAloudStatus(chatId: String? = null): AidenReadAloudStatus = executeRequest(
        if (chatId == null) "/read-aloud" else "/chats/$chatId/read-aloud"
    ) { bytes -> decode(bytes) }

    suspend fun startReadAloud(chatId: String, request: AidenReadAloudStart): AidenReadAloudJob = executeRequest(
        "/chats/$chatId/read-aloud", method = "POST", bodyJson = json.encodeToString(request), retryConnectionFailure = false
    ) { bytes -> decode(bytes) }

    suspend fun stopReadAloud(chatId: String, requestId: String): Unit = executeRequest(
        "/chats/$chatId/read-aloud/stop", method = "POST", bodyJson = json.encodeToString(AidenReadAloudStop(requestId)), retryConnectionFailure = false
    ) { Unit }

    suspend fun readAloudAudio(chatId: String, jobId: String, segment: Int, offset: Int): AidenReadAloudAudio = executeRequest(
        "/chats/$chatId/read-aloud/audio/$jobId/$segment/$offset"
    ) { bytes -> decode(bytes) }

    suspend fun speechStatus(): AidenSpeechStatus = executeRequest("/speech") { bytes -> decode(bytes) }

    suspend fun selectSpeechModel(modelId: String): AidenSpeechStatus = executeRequest(
        "/speech",
        method = "PATCH",
        bodyJson = json.encodeToString(AidenSpeechSelectionRequest(modelId))
    ) { bytes -> decode(bytes) }

    suspend fun downloadSpeechModel(modelId: String): AidenSpeechStatus = executeRequest(
        "/speech/models/$modelId/download",
        method = "POST",
        acceptedStatus = setOf(202)
    ) { bytes -> decode(bytes) }

    suspend fun cancelSpeechModelDownload(modelId: String): AidenSpeechStatus = executeRequest(
        "/speech/models/$modelId/download",
        method = "DELETE"
    ) { bytes -> decode(bytes) }

    suspend fun transcribeSpeech(pcmBase64: String, modelId: String): AidenSpeechTranscription {
        val (body, compressed) = withContext(Dispatchers.Default) {
            val body = json.encodeToString(AidenSpeechTranscriptionRequest(pcmBase64 = pcmBase64, modelId = modelId))
            val bodyBytes = body.toByteArray(Charsets.UTF_8)
            val gzip = if (speechRequestGzipSupported) {
                ByteArrayOutputStream().use { output ->
                    GZIPOutputStream(output).use { it.write(bodyBytes) }
                    output.toByteArray()
                }
            } else null
            body to gzip?.takeIf { it.size < bodyBytes.size }
        }
        return executeRequest(
            "/speech/transcriptions",
            method = "POST",
            bodyJson = if (compressed == null) body else null,
            bodyBytes = compressed,
            headers = if (compressed != null) mapOf("Content-Encoding" to "gzip") else emptyMap(),
            requestTimeoutSeconds = 120
        ) { bytes -> decode(bytes) }
    }

    // --- Files & Git ---
    suspend fun workspaceFiles(workspaceId: String): AidenWorkspaceFileIndex = executeRequest(
        "/workspaces/$workspaceId/files"
    ) { bytes ->
        val index = json.decodeFromString<AidenWorkspaceFileIndex>(String(bytes, Charsets.UTF_8))
        AidenWorkspaceEnvironmentValidation.validated(index)
    }

    suspend fun workspaceLinkedFile(workspaceId: String, reference: String): AidenWorkspaceFileDocument {
        val path = AidenWorkspaceFileLink.path(reference) ?: throw AidenRemoteClientException.InvalidResponse()
        if (!workspaceFileByPathUnsupported) {
            try {
                val encodedPath = URLEncoder.encode(path, Charsets.UTF_8.name()).replace("+", "%20")
                return executeRequest(
                    "/workspaces/$workspaceId/files/by-path?path=$encodedPath",
                    maximumResponseBytes = AidenRemoteProtocol.MAX_FILE_JSON_BODY_BYTES
                ) { bytes ->
                    val doc = json.decodeFromString<AidenWorkspaceFileDocument>(String(bytes, Charsets.UTF_8))
                    AidenWorkspaceEnvironmentValidation.validatedSave(doc, path)
                }
            } catch (error: AidenRemoteClientException.Server) {
                if (error.statusCode == 404 && error.body.code == AidenRemoteErrorCode.NOT_FOUND) {
                    workspaceFileByPathUnsupported = true
                } else {
                    throw error
                }
            }
        }
        return workspaceLinkedFileLegacyWalk(workspaceId, path)
    }

    private suspend fun workspaceLinkedFileLegacyWalk(workspaceId: String, path: String): AidenWorkspaceFileDocument {
        val parts = path.split("/")
        var directory: String? = null
        var requests = 0
        for (index in parts.indices) {
            val target = parts.take(index + 1).joinToString("/")
            var cursor: String? = null
            var found: AidenWorkspaceFileEntry?
            do {
                if (++requests > 40) throw AidenRemoteClientException.InvalidResponse()
                val page = workspaceFilePage(workspaceId, directory, cursor)
                found = page.entries.firstOrNull { it.displayPath == target }
                cursor = page.nextCursor
            } while (found == null && cursor != null)
            val entry = found ?: throw AidenRemoteClientException.InvalidResponse()
            if (index == parts.lastIndex) {
                if (entry.kind != AidenWorkspaceFileKind.FILE) throw AidenRemoteClientException.InvalidResponse()
                return workspaceFile(workspaceId, entry.id)
            }
            if (entry.kind != AidenWorkspaceFileKind.DIRECTORY) throw AidenRemoteClientException.InvalidResponse()
            directory = entry.id
        }
        throw AidenRemoteClientException.InvalidResponse()
    }

    suspend fun workspaceFilePage(workspaceId: String, directoryId: String? = null, cursor: String? = null): AidenWorkspaceFileIndex {
        require(directoryId == null || AidenWorkspaceEnvironmentValidation.opaqueFileID(directoryId))
        require(cursor == null || cursor.matches(Regex("^cur_[A-Za-z0-9_-]{43}$")))
        val suffix = "?tree=1" + (directoryId?.let { "&directory=$it" } ?: "") + (cursor?.let { "&cursor=$it" } ?: "")
        return executeRequest("/workspaces/$workspaceId/files$suffix", maximumResponseBytes = 2 * 1_024 * 1_024) { bytes ->
            val index = json.decodeFromString<AidenWorkspaceFileIndex>(String(bytes, Charsets.UTF_8))
            AidenWorkspaceEnvironmentValidation.validatedPage(index)
        }
    }

    suspend fun workspaceFile(workspaceId: String, fileId: String): AidenWorkspaceFileDocument = executeRequest(
        "/workspaces/$workspaceId/files/$fileId"
    ) { bytes ->
        val doc = json.decodeFromString<AidenWorkspaceFileDocument>(String(bytes, Charsets.UTF_8))
        AidenWorkspaceEnvironmentValidation.validated(doc, fileId)
    }

    suspend fun writeWorkspaceFile(
        workspaceId: String,
        fileId: String,
        displayPath: String,
        content: String,
        expectedVersion: String
    ): AidenWorkspaceFileDocument = executeRequest(
        "/workspaces/$workspaceId/files/$fileId",
        method = "PUT",
        bodyJson = json.encodeToString(AidenWorkspaceFileWriteRequest(content = content, expectedVersion = expectedVersion))
    ) { bytes ->
        val doc = json.decodeFromString<AidenWorkspaceFileDocument>(String(bytes, Charsets.UTF_8))
        AidenWorkspaceEnvironmentValidation.validatedSave(doc, displayPath)
    }

    suspend fun gitReview(workspaceId: String): AidenGitResult = executeRequest(
        "/workspaces/$workspaceId/git/review"
    ) { bytes ->
        val result = json.decodeFromString(AidenGitResultWire, String(bytes, Charsets.UTF_8))
        AidenWorkspaceEnvironmentValidation.validated(result)
    }

    suspend fun gitDiff(workspaceId: String, snapshotId: String, fileId: String): AidenGitResult = executeRequest(
        "/workspaces/$workspaceId/git/diff",
        method = "POST",
        bodyJson = json.encodeToString(AidenGitDiffRequest(snapshotId = snapshotId, fileId = fileId))
    ) { bytes ->
        val result = json.decodeFromString(AidenGitResultWire, String(bytes, Charsets.UTF_8))
        AidenWorkspaceEnvironmentValidation.validated(result)
    }

    suspend fun gitBranches(workspaceId: String): AidenGitResult = executeRequest(
        "/workspaces/$workspaceId/git/branches"
    ) { bytes ->
        val result = json.decodeFromString(AidenGitResultWire, String(bytes, Charsets.UTF_8))
        AidenWorkspaceEnvironmentValidation.validated(result)
    }

    suspend fun createGitBranch(
        workspaceId: String,
        name: String,
        startPoint: String,
        idempotencyKey: UUID = UUID.randomUUID()
    ): AidenGitResult = executeRequest(
        "/workspaces/$workspaceId/git/branches",
        method = "POST",
        bodyJson = json.encodeToString(AidenGitCreateBranchRequest(name = name, startPoint = startPoint)),
        idempotencyKey = idempotencyKey,
        acceptedStatus = setOf(202)
    ) { bytes ->
        val result = json.decodeFromString(AidenGitResultWire, String(bytes, Charsets.UTF_8))
        AidenWorkspaceEnvironmentValidation.validated(result)
    }

    suspend fun checkoutGitBranch(
        workspaceId: String,
        branch: String,
        snapshotId: String,
        idempotencyKey: UUID = UUID.randomUUID()
    ): AidenGitResult = executeRequest(
        "/workspaces/$workspaceId/git/checkout",
        method = "POST",
        bodyJson = json.encodeToString(AidenGitCheckoutRequest(branch = branch, snapshotId = snapshotId)),
        idempotencyKey = idempotencyKey,
        acceptedStatus = setOf(202)
    ) { bytes ->
        val result = json.decodeFromString(AidenGitResultWire, String(bytes, Charsets.UTF_8))
        AidenWorkspaceEnvironmentValidation.validated(result)
    }

    suspend fun commitGit(
        workspaceId: String,
        snapshotId: String,
        message: String,
        stagedOnly: Boolean,
        idempotencyKey: UUID = UUID.randomUUID()
    ): AidenGitResult = executeRequest(
        "/workspaces/$workspaceId/git/commit",
        method = "POST",
        bodyJson = json.encodeToString(
            AidenGitCommitRequest(
                snapshotId = snapshotId,
                message = message,
                scope = if (stagedOnly) "staged-reviewed" else "all-reviewed"
            )
        ),
        idempotencyKey = idempotencyKey,
        acceptedStatus = setOf(202)
    ) { bytes ->
        val result = json.decodeFromString(AidenGitResultWire, String(bytes, Charsets.UTF_8))
        AidenWorkspaceEnvironmentValidation.validated(result)
    }

    suspend fun gitPushCapability(workspaceId: String): AidenGitResult = executeRequest(
        "/workspaces/$workspaceId/git/push-capability"
    ) { bytes ->
        val result = json.decodeFromString(AidenGitResultWire, String(bytes, Charsets.UTF_8))
        AidenWorkspaceEnvironmentValidation.validated(result)
    }

    suspend fun pushGit(
        workspaceId: String,
        snapshotId: String,
        remote: String,
        branch: String,
        idempotencyKey: UUID = UUID.randomUUID()
    ): AidenGitResult = executeRequest(
        "/workspaces/$workspaceId/git/push",
        method = "POST",
        bodyJson = json.encodeToString(AidenGitPushRequest(snapshotId = snapshotId, remote = remote, branch = branch)),
        idempotencyKey = idempotencyKey,
        acceptedStatus = setOf(202)
    ) { bytes ->
        val result = json.decodeFromString(AidenGitResultWire, String(bytes, Charsets.UTF_8))
        AidenWorkspaceEnvironmentValidation.validated(result)
    }

    suspend fun compareGit(workspaceId: String, baseRef: String): AidenGitResult = executeRequest(
        "/workspaces/$workspaceId/git/compare",
        method = "POST",
        bodyJson = json.encodeToString(AidenGitCompareRequest(baseRef = baseRef))
    ) { bytes ->
        val result = json.decodeFromString(AidenGitResultWire, String(bytes, Charsets.UTF_8))
        AidenWorkspaceEnvironmentValidation.validated(result)
    }

    suspend fun gitComparisonDiff(workspaceId: String, comparisonId: String, fileId: String): AidenGitResult {
        AidenBotWire.validateIdentifier(workspaceId, "workspaceId", AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH)
        return executeRequest(
            "/workspaces/$workspaceId/git/comparison-diff",
            method = "POST",
            bodyJson = json.encodeToString(
                AidenGitComparisonDiffRequest(comparisonId = comparisonId, fileId = fileId)
            )
        ) { bytes ->
            val result = strictContractDecode {
                strictJsonParser.decodeFromString(AidenGitResultWire, String(bytes, Charsets.UTF_8))
            }
            AidenWorkspaceEnvironmentValidation.validated(result)
        }
    }

    suspend fun gitWorktrees(workspaceId: String): AidenGitResult = executeRequest(
        "/workspaces/$workspaceId/git/worktrees"
    ) { bytes ->
        val result = json.decodeFromString(AidenGitResultWire, String(bytes, Charsets.UTF_8))
        AidenWorkspaceEnvironmentValidation.validated(result)
    }

    suspend fun createGitWorktree(
        workspaceId: String,
        branch: String,
        name: String,
        idempotencyKey: UUID = UUID.randomUUID()
    ): AidenGitResult = executeRequest(
        "/workspaces/$workspaceId/git/worktrees",
        method = "POST",
        bodyJson = json.encodeToString(AidenGitCreateWorktreeRequest(branch = branch, name = name)),
        idempotencyKey = idempotencyKey,
        acceptedStatus = setOf(202)
    ) { bytes ->
        val result = json.decodeFromString(AidenGitResultWire, String(bytes, Charsets.UTF_8))
        AidenWorkspaceEnvironmentValidation.validated(result)
    }

    suspend fun deleteManagedGitWorktree(
        workspaceId: String,
        revision: String,
        idempotencyKey: UUID = UUID.randomUUID()
    ): AidenGitResult = executeRequest(
        "/workspaces/$workspaceId/git/managed-worktree",
        method = "DELETE",
        ifMatchRevision = revision,
        idempotencyKey = idempotencyKey,
        bodyJson = json.encodeToString(AidenForegroundConfirmation()),
        acceptedStatus = setOf(202)
    ) { bytes ->
        val result = json.decodeFromString(AidenGitResultWire, String(bytes, Charsets.UTF_8))
        AidenWorkspaceEnvironmentValidation.validated(result)
    }

    // --- Models & Usage ---
    suspend fun modelCatalog(): AidenModelCatalog = executeRequest("/models") { bytes -> decode(bytes) }

    suspend fun usage(range: String = "30d"): AidenUsageSummary {
        // Revision 71 adds `month`, the calendar month so far.
        if (!listOf("7d", "30d", "90d", "1y", "all", "month").contains(range)) {
            throw AidenRemoteClientException.InvalidResponse()
        }
        return executeRequest("/usage?range=$range") { bytes -> decode(bytes) }
    }

    // --- Simulators (contract revision 26, `simulators:mobile`) ---

    /**
     * The Mac's shared simulators. With [chatId] the listing also names the
     * devices attached to that chat and never starts the hub; without it the
     * Mac may start an installed hub, so call that form only on a user action.
     */
    suspend fun simulators(chatId: String? = null): AidenSimulatorListing {
        val query = chatId?.let { "?chatId=" + URLEncoder.encode(it, Charsets.UTF_8.name()) } ?: ""
        return executeRequest(
            "/simulators$query",
            maximumResponseBytes = AidenRemoteProtocol.MAX_JSON_BODY_BYTES
        ) { bytes -> decode(bytes) }
    }

    /** Boots the device when needed, which can take tens of seconds. */
    suspend fun openSimulator(deviceId: String): AidenSimulatorDevice {
        requireSimulatorDeviceId(deviceId)
        return executeRequest(
            "/simulators/open",
            method = "POST",
            bodyJson = json.encodeToString(AidenSimulatorDeviceRequest(deviceId)),
            requestTimeoutSeconds = SIMULATOR_OPEN_TIMEOUT_SECONDS,
            retryConnectionFailure = false,
            maximumResponseBytes = AidenRemoteProtocol.MAX_JSON_BODY_BYTES
        ) { bytes ->
            val device = json.decodeFromString<AidenSimulatorOpenResponse>(String(bytes, Charsets.UTF_8)).device
            if (device.id != deviceId) throw AidenRemoteClientException.InvalidResponse()
            device
        }
    }

    /** Shuts the device down. Callers confirm with the user first. */
    suspend fun shutdownSimulator(deviceId: String) {
        requireSimulatorDeviceId(deviceId)
        executeRequest(
            "/simulators/shutdown",
            method = "POST",
            bodyJson = json.encodeToString(AidenSimulatorDeviceRequest(deviceId)),
            retryConnectionFailure = false,
            maximumResponseBytes = AidenRemoteProtocol.MAX_JSON_BODY_BYTES
        ) { bytes ->
            if (!json.decodeFromString<AidenSimulatorShutdownResponse>(String(bytes, Charsets.UTF_8)).ok) {
                throw AidenRemoteClientException.InvalidResponse()
            }
        }
    }

    /**
     * The pinned client for long-lived simulator streams: the MJPEG body and
     * the input socket stay open as long as the viewer shows the device, so
     * neither may hit a read or call timeout while the screen is still.
     */
    internal val simulatorStreamingClient: OkHttpClient by lazy {
        httpClient.newBuilder()
            .readTimeout(0, TimeUnit.MILLISECONDS)
            .callTimeout(0, TimeUnit.MILLISECONDS)
            .build()
    }

    /** `GET …/helper/{deviceId}/stream.mjpeg` through the Mac's authenticated relay. */
    internal fun simulatorMjpegRequest(deviceId: String): Request {
        requireSimulatorDeviceId(deviceId)
        return simulatorRequest("$SIMULATOR_HELPER_PATH/$deviceId/stream.mjpeg")
            .addHeader("Accept", "multipart/x-mixed-replace")
            .get()
            .build()
    }

    /**
     * The helper input socket. Native clients send no `Origin`: the relay
     * refuses browser-origin upgrades.
     */
    internal fun simulatorInputRequest(deviceId: String): Request {
        requireSimulatorDeviceId(deviceId)
        return simulatorRequest("$SIMULATOR_HELPER_PATH/ws?device=$deviceId").get().build()
    }

    private fun simulatorRequest(path: String): Request.Builder {
        if (credential.isNullOrEmpty()) throw AidenRemoteClientException.MissingCredential
        return Request.Builder()
            .url("$endpoint$path")
            .addHeader("Aiden-Protocol-Version", AidenRemoteProtocol.VERSION.toString())
            .addHeader("Authorization", "Bearer $credential")
    }

    private fun requireSimulatorDeviceId(deviceId: String) {
        if (!AidenSimulators.isValidDeviceId(deviceId)) {
            throw AidenRemoteClientException.InvalidResponse("Invalid simulator device id.")
        }
    }

    private fun decodeScheduledTask(bytes: ByteArray): AidenScheduledTask {
        val task = strictContractDecode {
            strictJsonParser.decodeFromString<AidenScheduledTask>(String(bytes, Charsets.UTF_8))
        }
        return AidenScheduledTaskValidation.tasks(listOf(task)).first()
    }

    private fun validateRevisionHeader(value: String) {
        if (value.isEmpty() || value.length > AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH ||
            value.any { it.code !in 0x21..0x7e }
        ) {
            throw AidenRemoteClientException.InvalidResponse()
        }
    }

    private fun validateOpaqueFileIdentifier(value: String) {
        if (!AidenWorkspaceEnvironmentValidation.opaqueFileID(value)) {
            throw AidenRemoteClientException.InvalidResponse()
        }
    }

    // Request/Response helper DTOs
    @Serializable
    private data class PairingExchangeRequest(
        val secret: String,
        val deviceName: String,
        val deviceType: String,
        val clientVersion: String,
        val acceptsDisplayName: Boolean? = null,
        val acceptsBotCapabilities: Boolean? = null,
        val acceptsProgressCapabilities: Boolean? = null
    )

    @Serializable
    private data class DeviceCapabilitiesUpdateRequest(
        val accepts: List<AidenRemoteCapability>
    )

    @Serializable
    private data class DeviceCapabilitiesUpdateResponse(
        val capabilities: List<AidenRemoteCapability>
    )

    @Serializable
    private data class WorkspaceListResponse(val workspaces: List<AidenWorkspace>)

    @Serializable
    private data class BrowserRootListResponse(val roots: List<AidenBrowserRoot>)

    @Serializable
    private data class BrowserSelectionRequest(val location: String)

    @Serializable
    private data class ChatListResponse(val chats: List<AidenChat>)

    @Serializable
    private data class ChatCreateRequest(
        val workspaceId: String,
        val providerId: String? = null,
        val modelId: String? = null,
        /** Revision 51: a chat started under Chats gets a hidden folder of its own. Omitted otherwise. */
        val noWorkspace: Boolean? = null
    )

    @Serializable
    private data class ChatUpdateRequest(val title: String)

    @Serializable
    private data class ChatTriageResponse(
        val chatId: String,
        val revision: Int,
        @Serializable(with = InstantIso8601Serializer::class) val updatedAt: Instant,
        @Serializable(with = InstantIso8601Serializer::class) val pinnedAt: Instant? = null,
        @Serializable(with = InstantIso8601Serializer::class) val doneAt: Instant? = null,
        @Serializable(with = InstantIso8601Serializer::class) val snoozedUntil: Instant? = null
    )

    /** Encodes to `{}` without a message id so the Mac reads through its newest message. */
    @Serializable
    private data class ChatReadRequest(val throughMessageId: String? = null)

    @Serializable
    private data class ChatForkRequest(
        val messageId: String,
        val position: AidenChatForkPosition,
        val summary: ChatForkSummaryRequest? = null
    )

    /** `{"continueIn":{"workspaceId":"..."}}`: no message id, position or summary. */
    @Serializable
    internal data class ChatContinueInNewChatRequest(val continueIn: ChatContinueInRequest)

    @Serializable
    internal data class ChatContinueInRequest(val workspaceId: String)

    /** Encodes to `{}` for an unfocused summary. */
    @Serializable
    private data class ChatForkSummaryRequest(val focus: String? = null)

    @Serializable
    private data class ChatNewWorktreeRequest(val text: String)

    @Serializable
    private data class ScheduledTaskListResponse(val tasks: List<AidenScheduledTask>)

    @Serializable
    private data class ScheduledScriptListResponse(val scripts: List<AidenScheduledScript>)

    @Serializable
    private data class ScheduledMcpServerListResponse(val servers: List<AidenScheduledMcpServer>)

    @Serializable
    private data class ScheduledRunListResponse(val runs: List<AidenScheduledRun>)

    @Serializable
    private data class ScheduledRunNotificationListResponse(
        val notifications: List<AidenScheduledRunNotification>,
        val now: Long
    )
}

@Serializable
data class AidenWorkspaceFileWriteRequest(
    val content: String,
    val expectedVersion: String
)

@Serializable
data class AidenGitDiffRequest(
    val snapshotId: String,
    val fileId: String
)

@Serializable
data class AidenGitCreateBranchRequest(
    val name: String,
    val startPoint: String,
    val confirmedForeground: Boolean = true
)

@Serializable
data class AidenGitCheckoutRequest(
    val branch: String,
    val snapshotId: String,
    val confirmedForeground: Boolean = true
)

@Serializable
data class AidenGitCommitRequest(
    val snapshotId: String,
    val message: String,
    val scope: String,
    val confirmedForeground: Boolean = true
)

@Serializable
data class AidenGitPushRequest(
    val snapshotId: String,
    val remote: String,
    val branch: String,
    val confirmedForeground: Boolean = true
)

@Serializable
data class AidenGitCompareRequest(
    val baseRef: String
)

@Serializable
data class AidenGitComparisonDiffRequest(
    val comparisonId: String,
    val fileId: String
)

@Serializable
data class AidenGitCreateWorktreeRequest(
    val branch: String,
    val name: String,
    val confirmedForeground: Boolean = true
)

@Serializable
data class AidenForegroundConfirmation(
    val confirmedForeground: Boolean = true
)

private suspend fun Call.await(): Response = suspendCancellableCoroutine { continuation ->
    continuation.invokeOnCancellation {
        cancel()
    }
    enqueue(object : Callback {
        override fun onResponse(call: Call, response: Response) {
            continuation.resume(response)
        }
        override fun onFailure(call: Call, e: IOException) {
            continuation.resumeWithException(e)
        }
    })
}

private data class BufferedHttpResponse(val code: Int, val bytes: ByteArray, val etag: String?, val retryAfter: String? = null)

/** Keep cancellation connected to the socket until the body is consumed and closed. */
@OptIn(DelicateCoroutinesApi::class)
private suspend fun Call.awaitBody(maximumBytes: Int?): BufferedHttpResponse = coroutineScope {
    val readerScope = this
    suspendCancellableCoroutine { continuation ->
        continuation.invokeOnCancellation { this@awaitBody.cancel() }
        enqueue(object : Callback {
            override fun onResponse(call: Call, response: Response) {
                // Return the OkHttp per-host slot at headers, not after a slow
                // body. ATOMIC guarantees use/close even if cancellation wins
                // before the IO worker starts; the scope owns its completion.
                readerScope.launch(Dispatchers.IO, start = CoroutineStart.ATOMIC) {
                    val result = try {
                        response.use {
                            if (!continuation.isActive) return@launch
                            val bytes = if (maximumBytes != null) {
                                it.body.readBounded(maximumBytes)
                            } else {
                                it.body?.bytes() ?: ByteArray(0)
                            }
                            BufferedHttpResponse(it.code, bytes, it.header("ETag"), it.header("Retry-After"))
                        }
                    } catch (error: Exception) {
                        continuation.resumeWithException(error)
                        return@launch
                    }
                    // Only plain data crosses the dispatch boundary: cancellation
                    // cannot discard an open response before the caller receives it.
                    continuation.resume(result)
                }
            }

            override fun onFailure(call: Call, e: IOException) {
                continuation.resumeWithException(e)
            }
        })
    }
}

private class ResponseBodyLimitExceededException : IOException("response body exceeds limit")

/**
 * Streams the body to [file], refusing more than [maximumBytes]. Stops with a
 * cancellation once [isActive] turns false, so a closed player stops the read.
 */
private fun ResponseBody?.writeBounded(file: File, maximumBytes: Long, isActive: () -> Boolean): Long {
    val body = this ?: return 0L
    if (body.contentLength() > maximumBytes) throw ResponseBodyLimitExceededException()
    var total = 0L
    body.byteStream().use { input ->
        file.outputStream().use { output ->
            val buffer = ByteArray(64 * 1024)
            while (true) {
                if (!isActive()) throw CancellationException("recording read cancelled")
                val read = input.read(buffer)
                if (read < 0) break
                total += read
                if (total > maximumBytes) throw ResponseBodyLimitExceededException()
                output.write(buffer, 0, read)
            }
        }
    }
    return total
}

private fun ResponseBody?.readBounded(maximumBytes: Int): ByteArray {
    val body = this ?: return ByteArray(0)
    if (body.contentLength() > maximumBytes) throw ResponseBodyLimitExceededException()
    val output = ByteArrayOutputStream(minOf(maximumBytes, 64 * 1024))
    body.byteStream().use { input ->
        val buffer = ByteArray(16 * 1024)
        var total = 0
        while (true) {
            val read = input.read(buffer)
            if (read < 0) break
            total += read
            if (total > maximumBytes) throw ResponseBodyLimitExceededException()
            output.write(buffer, 0, read)
        }
    }
    return output.toByteArray()
}

/**
 * The `POST /chats/{chatId}/triage` body: each field the change sets, a
 * Snooze as an RFC 3339 millisecond UTC time or an explicit `null` to wake,
 * and `ifRevision` (never below 0).
 */
internal fun chatTriageRequestBody(change: AidenChatTriageChange, ifRevision: Int?): JsonObject = buildJsonObject {
    change.pinned?.let { put("pinned", it) }
    change.done?.let { put("done", it) }
    change.restoreDoneAt?.let { put("restoreDoneAt", InstantIso8601Serializer.millisecondFormat.format(it)) }
    when (val snooze = change.snooze) {
        is AidenChatTriageChange.Snooze.Until ->
            put("snoozeUntil", InstantIso8601Serializer.millisecondFormat.format(snooze.at))
        AidenChatTriageChange.Snooze.Wake -> put("snoozeUntil", kotlinx.serialization.json.JsonNull)
        null -> Unit
    }
    ifRevision?.let { put("ifRevision", maxOf(0, it)) }
}

/**
 * Revision 50 (`attachments:raw`): a PNG or JPEG picture sent to an upload route as its own
 * bytes, its name percent-encoded UTF-8 in `Aiden-Attachment-Name`. Anything the raw route would
 * refuse keeps the JSON envelope, so the Mac answers it as it always has.
 */
internal class AidenRawAttachmentUpload private constructor(
    val mimeType: String,
    val encodedName: String,
    val data: ByteArray
) {
    companion object {
        const val NAME_HEADER = "Aiden-Attachment-Name"
        /** The largest picture a Mac takes (8 MiB). */
        const val MAX_BYTES = 8 * 1024 * 1024
        const val MAX_ENCODED_NAME_LENGTH = 2_048
        private val MIME_TYPES = setOf("image/png", "image/jpeg")
        private const val UNRESERVED = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~"
        private val HEX = "0123456789ABCDEF".toCharArray()

        fun from(upload: AidenAttachmentUpload): AidenRawAttachmentUpload? {
            if (upload !is AidenAttachmentUpload.Image || upload.mimeType !in MIME_TYPES) return null
            val data = runCatching { Base64.getDecoder().decode(upload.data) }.getOrNull() ?: return null
            if (data.isEmpty() || data.size > MAX_BYTES) return null
            val name = encodeName(upload.name)
            if (name.isEmpty() || name.length > MAX_ENCODED_NAME_LENGTH) return null
            return AidenRawAttachmentUpload(upload.mimeType, name, data)
        }

        /** RFC 3986 percent-encoding of the UTF-8 bytes; only unreserved characters stay as they are. */
        fun encodeName(name: String): String = buildString {
            for (byte in name.toByteArray(Charsets.UTF_8)) {
                val value = byte.toInt() and 0xff
                val char = value.toChar()
                if (value < 0x80 && char in UNRESERVED) {
                    append(char)
                } else {
                    append('%').append(HEX[value shr 4]).append(HEX[value and 0x0f])
                }
            }
        }
    }
}

/**
 * Revision 73 (`inbox:events`): parses `GET /inbox/events` frames. Frames carry no SSE `id:`
 * cursor; an optional `event:` line must match the JSON `type`, and EOF never applies a
 * pending partial frame.
 */
internal object AidenInboxHintStream {
    internal const val MAX_FRAME_BYTES = 160 * 1_024

    private fun wireType(event: AidenInboxHintEvent): String = when (event) {
        AidenInboxHintEvent.Ready -> "ready"
        is AidenInboxHintEvent.Hint -> "hint"
    }

    fun decodeFrame(rawBytes: ByteArray, eventName: String?): AidenInboxHintEvent {
        if (rawBytes.size > MAX_FRAME_BYTES) {
            throw AidenRemoteContractException.PayloadTooLarge
        }
        val event = AidenSeamlessSyncWire.inboxHintEvent(rawBytes)
        if (eventName != null && eventName != wireType(event)) {
            throw AidenSSEParserException.EventNameMismatch
        }
        return event
    }

    fun parse(inputStream: InputStream): Flow<AidenInboxHintEvent> = flow {
        val reader = BoundedInboxSseLineReader(inputStream, MAX_FRAME_BYTES)
        var eventName: String? = null
        val dataLines = mutableListOf<String>()
        var frameBytes = 0

        fun reset() {
            eventName = null
            dataLines.clear()
            frameBytes = 0
        }

        while (true) {
            val line = reader.readLine() ?: break
            frameBytes += line.toByteArray(Charsets.UTF_8).size + 1
            if (frameBytes > MAX_FRAME_BYTES) {
                throw AidenSSEParserException.FrameTooLarge
            }
            if (line.isEmpty()) {
                if (dataLines.isEmpty()) {
                    if (eventName != null) {
                        reset()
                        throw AidenSSEParserException.MissingData
                    }
                    frameBytes = 0
                    continue
                }
                val name = eventName
                val raw = dataLines.joinToString("\n").toByteArray(Charsets.UTF_8)
                reset()
                emit(decodeFrame(raw, name))
                continue
            }
            if (line.startsWith(":")) continue
            val colon = line.indexOf(':')
            val field: String
            var value: String
            if (colon == -1) {
                field = line
                value = ""
            } else {
                field = line.substring(0, colon)
                value = line.substring(colon + 1)
                if (value.startsWith(" ")) value = value.substring(1)
            }
            when (field) {
                "event" -> eventName = value
                "data" -> dataLines.add(value)
            }
        }
        // EOF is not a frame delimiter: discard any pending partial frame.
    }
}

/**
 * Reads UTF-8 lines from an SSE body without buffering more than [maxLineBytes] for one line,
 * so a host that omits newlines cannot grow memory without bound.
 */
private class BoundedInboxSseLineReader(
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

    private fun decodeLine(): String = String(lineBytes.toByteArray(), Charsets.UTF_8)
}

/**
 * A request body that reports how much of itself has gone, for an upload's progress bar. A retry
 * on a fresh connection writes it again from the start; the bar only moves forward.
 */
internal class AidenProgressRequestBody(
    private val bytes: ByteArray,
    private val contentType: MediaType,
    private val onProgress: ((Float) -> Unit)?
) : RequestBody() {
    override fun contentType(): MediaType = contentType
    override fun contentLength(): Long = bytes.size.toLong()
    override fun writeTo(sink: BufferedSink) {
        if (onProgress == null || bytes.isEmpty()) {
            sink.write(bytes)
            return
        }
        var sent = 0
        while (sent < bytes.size) {
            val count = minOf(SEGMENT_BYTES, bytes.size - sent)
            sink.write(bytes, sent, count)
            sink.flush()
            sent += count
            onProgress.invoke(sent.toFloat() / bytes.size)
        }
    }

    private companion object {
        const val SEGMENT_BYTES = 64 * 1024
    }
}
