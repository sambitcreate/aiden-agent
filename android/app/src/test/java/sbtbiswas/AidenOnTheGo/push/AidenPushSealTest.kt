package sbtbiswas.AidenOnTheGo.push

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import java.util.Base64

class AidenPushSealTest {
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
    fun opensTheCommittedVector() {
        val vector = loadVector()
        val key = Base64.getDecoder().decode(vector.keyBase64)
        assertEquals(vector.pairingTag, AidenPushSeal.pairingTag(key))
        assertEquals(vector.preview, AidenPushSeal.open(key, vector.kind, vector.expectedSealed))
    }

    @Test
    fun wrongKindOrKeyReturnsNull() {
        val vector = loadVector()
        val key = Base64.getDecoder().decode(vector.keyBase64)
        val wrongKey = key.copyOf().apply { this[0] = (this[0].toInt() xor 1).toByte() }
        assertNull(AidenPushSeal.open(key, "question", vector.expectedSealed))
        assertNull(AidenPushSeal.open(wrongKey, vector.kind, vector.expectedSealed))
        assertNull(AidenPushSeal.open(key, vector.kind, "not-valid-base64!!!"))
    }
}
