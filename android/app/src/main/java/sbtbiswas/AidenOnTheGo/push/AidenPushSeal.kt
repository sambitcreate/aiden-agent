package sbtbiswas.AidenOnTheGo.push

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import java.security.MessageDigest
import java.util.Base64
import java.util.Locale
import javax.crypto.Cipher
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

@Serializable
data class AidenPushPreview(
    val title: String,
    val body: String,
    val deepLink: String,
    val category: String? = null,
    val userInfo: Map<String, String>? = null
)

object AidenPushSeal {
    private const val KEY_BYTES = 32
    private const val NONCE_BYTES = 12
    private const val TAG_BYTES = 16
    private const val MAX_PLAINTEXT_BYTES = 2048
    private const val MAX_SEALED_CHARS = 4096

    private val json = Json { ignoreUnknownKeys = false }

    fun pairingTag(key: ByteArray): String {
        require(key.size == KEY_BYTES) { "Push preview key must be $KEY_BYTES bytes." }
        val digest = MessageDigest.getInstance("SHA-256").digest(key)
        return digest.take(8).joinToString("") { String.format(Locale.US, "%02x", it) }
    }

    fun open(key: ByteArray, kind: String, sealed: String): AidenPushPreview? {
        if (key.size != KEY_BYTES || sealed.isEmpty() || sealed.length > MAX_SEALED_CHARS) {
            return null
        }
        return try {
            val combined = Base64.getDecoder().decode(sealed)
            if (combined.size < NONCE_BYTES + TAG_BYTES) return null
            val nonce = combined.copyOfRange(0, NONCE_BYTES)
            val cipherAndTag = combined.copyOfRange(NONCE_BYTES, combined.size)
            val aad = "aiden-push-v1|$kind|${pairingTag(key)}".toByteArray(Charsets.UTF_8)
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(
                Cipher.DECRYPT_MODE,
                SecretKeySpec(key, "AES"),
                GCMParameterSpec(128, nonce)
            )
            cipher.updateAAD(aad)
            val plaintext = cipher.doFinal(cipherAndTag)
            if (plaintext.size > MAX_PLAINTEXT_BYTES) return null
            json.decodeFromString(AidenPushPreview.serializer(), plaintext.toString(Charsets.UTF_8))
        } catch (_: Throwable) {
            null
        }
    }
}
