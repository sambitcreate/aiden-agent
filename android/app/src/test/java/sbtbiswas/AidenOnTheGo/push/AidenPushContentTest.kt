package sbtbiswas.AidenOnTheGo.push

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import java.util.Base64
import javax.crypto.Cipher
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

class AidenPushContentTest {
    @Serializable
    private data class Vector(
        val version: Int,
        val keyBase64: String,
        val nonceBase64: String,
        val kind: String,
        val pairingTag: String,
        val preview: AidenPushPreview,
        val expectedSealed: String
    )

    private fun loadVector(): Vector {
        val text = javaClass.classLoader!!.getResourceAsStream("push-seal.json")!!
            .bufferedReader(Charsets.UTF_8)
            .readText()
        return Json.decodeFromString(Vector.serializer(), text)
    }

    private fun seal(key: ByteArray, kind: String, preview: AidenPushPreview): String {
        val nonce = ByteArray(12) { (it + 1).toByte() }
        val aad = "aiden-push-v1|$kind|${AidenPushSeal.pairingTag(key)}".toByteArray(Charsets.UTF_8)
        val plaintext = Json.encodeToString(AidenPushPreview.serializer(), preview).toByteArray(Charsets.UTF_8)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, SecretKeySpec(key, "AES"), GCMParameterSpec(128, nonce))
        cipher.updateAAD(aad)
        val cipherAndTag = cipher.doFinal(plaintext)
        return Base64.getEncoder().encodeToString(nonce + cipherAndTag)
    }

    @Test
    fun opensTheVectorIntoTitleBodyAndActions() {
        val vector = loadVector()
        val key = Base64.getDecoder().decode(vector.keyBase64)
        val notification = AidenPushContent.from(
            data = mapOf(
                "kind" to vector.kind,
                "thread" to "chat-1",
                "pairing" to vector.pairingTag,
                "sealed" to vector.expectedSealed
            ),
            keyFor = { tag -> if (tag == vector.pairingTag) key else null }
        )
        assertEquals("Chief of Staff", notification.title)
        assertEquals("Allow Gmail: Send email?", notification.body)
        assertEquals(vector.preview.deepLink, notification.deepLink)
        assertEquals(AidenPushContent.CHANNEL_ALERTS, notification.channel)
        assertEquals(
            listOf(AidenPushActionKind.APPROVE, AidenPushActionKind.DENY),
            notification.actions.map { it.kind }
        )
    }

    @Test
    fun wrongKeyFallsBackToFixedCopy() {
        val vector = loadVector()
        val wrongKey = ByteArray(32) { 9 }
        val notification = AidenPushContent.from(
            data = mapOf(
                "kind" to vector.kind,
                "thread" to "chat-1",
                "pairing" to vector.pairingTag,
                "sealed" to vector.expectedSealed
            ),
            keyFor = { wrongKey }
        )
        assertEquals("Aiden", notification.title)
        assertEquals("Needs your approval", notification.body)
        assertNull(notification.deepLink)
        assertEquals(emptyList<AidenPushAction>(), notification.actions)
    }

    @Test
    fun missingOrMalformedCanAllowFailsClosedToDenyOnly() {
        val key = ByteArray(32) { (it + 7).toByte() }
        val pairing = AidenPushSeal.pairingTag(key)
        for (userInfo in listOf(
            mapOf("chatID" to "chat-1", "approvalID" to "ap-1"),
            mapOf("chatID" to "chat-1", "approvalID" to "ap-1", "canAllow" to ""),
            mapOf("chatID" to "chat-1", "approvalID" to "ap-1", "canAllow" to "yes"),
            mapOf("chatID" to "chat-1", "approvalID" to "ap-1", "canAllow" to "false")
        )) {
            val preview = AidenPushPreview(
                title = "Chief of Staff",
                body = "Allow command?",
                deepLink = "aiden-otg://chat/chat-1?instance=inst-1",
                category = "aiden.run.approval",
                userInfo = userInfo
            )
            val notification = AidenPushContent.from(
                data = mapOf(
                    "kind" to "approval",
                    "thread" to "chat-1",
                    "pairing" to pairing,
                    "sealed" to seal(key, "approval", preview)
                ),
                keyFor = { tag -> if (tag == pairing) key else null }
            )
            assertEquals(
                listOf(AidenPushActionKind.DENY),
                notification.actions.map { it.kind }
            )
        }
    }
}
