package sbtbiswas.AidenOnTheGo.models

import kotlinx.serialization.Serializable
import java.nio.ByteBuffer
import java.nio.charset.CharacterCodingException
import java.nio.charset.CodingErrorAction

/**
 * An object that lives on one paired machine, keyed by the machine and the paired device so
 * identical object IDs on two paired computers never collide. The device id also makes a new
 * pairing of the same computer issue new keys, so objects from the old pairing can never be
 * mistaken for objects of the new one.
 *
 * Mirrors iOS `AidenHostObjectID`.
 */
@Serializable
data class AidenHostObjectId(
    val instanceId: String,
    val deviceId: String,
    val objectId: String
) {
    /**
     * `<n>:<instance><n>:<device><n>:<object>`, where `n` is the UTF-8 byte length of the
     * segment that follows. Length prefixes keep the key unambiguous when an ID contains `:`.
     */
    val storageKey: String
        get() = listOf(instanceId, deviceId, objectId).joinToString("") { segment ->
            "${segment.toByteArray(Charsets.UTF_8).size}:$segment"
        }

    companion object {
        /**
         * Parses a key produced by [storageKey]. Returns null for a bad length, a non-canonical
         * length (a leading zero), the wrong number of segments, invalid UTF-8, or trailing
         * bytes. Never throws, whatever the input.
         */
        fun fromStorageKey(storageKey: String): AidenHostObjectId? {
            val bytes = storageKey.toByteArray(Charsets.UTF_8)
            var cursor = 0
            val segments = ArrayList<String>(3)
            repeat(3) {
                var length = 0L
                var digits = 0
                while (cursor < bytes.size && bytes[cursor].toInt() in 0x30..0x39) {
                    if (digits > 0 && bytes[cursor - digits].toInt() == 0x30) return null
                    val digit = bytes[cursor].toInt() - 0x30
                    length = length * 10 + digit
                    if (length > bytes.size) return null
                    cursor++
                    digits++
                }
                if (digits == 0 || cursor >= bytes.size || bytes[cursor].toInt() != 0x3A) return null
                cursor++
                val segmentLength = length.toInt()
                if (segmentLength > bytes.size - cursor) return null
                val segment = decodeUtf8(bytes, cursor, segmentLength) ?: return null
                segments.add(segment)
                cursor += segmentLength
            }
            if (cursor != bytes.size) return null
            return AidenHostObjectId(
                instanceId = segments[0],
                deviceId = segments[1],
                objectId = segments[2]
            )
        }

        /** Alias for [fromStorageKey], reading a key produced by [storageKey]. */
        fun parse(storageKey: String): AidenHostObjectId? = fromStorageKey(storageKey)

        private fun decodeUtf8(bytes: ByteArray, offset: Int, length: Int): String? {
            if (length == 0) return ""
            return try {
                val decoder = Charsets.UTF_8.newDecoder()
                    .onMalformedInput(CodingErrorAction.REPORT)
                    .onUnmappableCharacter(CodingErrorAction.REPORT)
                decoder.decode(ByteBuffer.wrap(bytes, offset, length)).toString()
            } catch (_: CharacterCodingException) {
                null
            }
        }
    }
}
