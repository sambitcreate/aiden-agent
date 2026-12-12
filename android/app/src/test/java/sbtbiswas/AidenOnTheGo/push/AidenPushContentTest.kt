package sbtbiswas.AidenOnTheGo.push

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import java.util.Base64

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
}
