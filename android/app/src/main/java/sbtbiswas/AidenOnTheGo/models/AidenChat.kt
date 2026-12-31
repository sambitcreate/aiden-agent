package sbtbiswas.AidenOnTheGo.models

import androidx.compose.runtime.Immutable
import kotlinx.serialization.KSerializer
import kotlinx.serialization.SerialName
import kotlinx.serialization.SerializationException
import kotlinx.serialization.Serializable
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.descriptors.PrimitiveKind
import kotlinx.serialization.descriptors.PrimitiveSerialDescriptor
import kotlinx.serialization.descriptors.SerialDescriptor
import kotlinx.serialization.descriptors.buildClassSerialDescriptor
import kotlinx.serialization.descriptors.nullable
import kotlinx.serialization.encoding.Decoder
import kotlinx.serialization.encoding.Encoder
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonDecoder
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonEncoder
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteContractException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorCode
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteProtocol
import sbtbiswas.AidenOnTheGo.protocol.InstantIso8601Serializer
import java.io.File
import java.time.Instant
import java.util.Base64
import java.util.UUID

@Serializable
enum class AidenChatRole {
    @SerialName("user") USER,
    @SerialName("assistant") ASSISTANT
}

@Serializable
enum class AidenAttachmentKind {
    @SerialName("image") IMAGE,
    @SerialName("text") TEXT
}

private val TOOL_CALL_ID = Regex("^call-[1-9][0-9]{0,15}$")

/**
 * Decodes an attachment's `toolCallId` without ever failing the message: a value
 * of the wrong type becomes null, like a malformed one (see [AidenMessageAttachment.placedToolCallId]).
 */
object AidenAttachmentToolCallIdSerializer : KSerializer<String?> {
    override val descriptor: SerialDescriptor = JsonElement.serializer().descriptor.nullable

    override fun deserialize(decoder: Decoder): String? {
        val json = decoder as? JsonDecoder ?: throw SerializationException("attachments decode from JSON only")
        val value = json.decodeJsonElement() as? JsonPrimitive ?: return null
        return value.takeIf { it.isString }?.content
    }

    @OptIn(kotlinx.serialization.ExperimentalSerializationApi::class)
    override fun serialize(encoder: Encoder, value: String?) {
        if (value == null) encoder.encodeNull() else encoder.encodeString(value)
    }
}

@Serializable
@Immutable
data class AidenMessageAttachment(
    val id: String,
    val name: String,
    val mimeType: String,
    val kind: AidenAttachmentKind,
    val size: Int,
    /**
     * Contract revision 44: on an assistant image, the timeline tool step that
     * produced it. Read through [placedToolCallId], which drops a malformed value.
     */
    @Serializable(with = AidenAttachmentToolCallIdSerializer::class)
    val toolCallId: String? = null
) {
    /** The producing step's public `call-N` id, or null when absent or malformed. */
    val placedToolCallId: String?
        get() = toolCallId?.takeIf { TOOL_CALL_ID.matches(it) }

    val isWireSafe: Boolean
        get() = id.isNotEmpty() &&
                id.length <= 256 &&
                id.all { c -> c in '0'..'9' || c in 'A'..'Z' || c in 'a'..'z' || c == '-' || c == '.' || c == ':' || c == '_' } &&
                name.isNotEmpty() &&
                name.length <= 255 &&
                name.all { c -> c.code > 0x1f && c.code != 0x7f && c != '/' && c != '\\' } &&
                mimeType.isNotEmpty() &&
                mimeType.length <= 120 &&
                size in 0..AidenRemoteProtocol.MAX_SAFE_INTEGER
}

@Serializable(with = AidenAttachmentUploadSerializer::class)
sealed interface AidenAttachmentUpload {
    val name: String
    val mimeType: String
    val kind: AidenAttachmentKind

    @Serializable
    @SerialName("image")
    data class Image(
        override val name: String,
        override val mimeType: String,
        val data: String,
        override val kind: AidenAttachmentKind = AidenAttachmentKind.IMAGE
    ) : AidenAttachmentUpload

    @Serializable
    @SerialName("text")
    data class Text(
        override val name: String,
        override val mimeType: String,
        val text: String,
        override val kind: AidenAttachmentKind = AidenAttachmentKind.TEXT
    ) : AidenAttachmentUpload
}

/**
 * The upload envelope every Mac route takes: the fields of the chosen kind only, with no
 * polymorphic `type` discriminator. Unknown keys are refused on decode.
 */
object AidenAttachmentUploadSerializer : KSerializer<AidenAttachmentUpload> {
    override val descriptor: SerialDescriptor = buildClassSerialDescriptor("AidenAttachmentUpload")

    override fun serialize(encoder: Encoder, value: AidenAttachmentUpload) {
        val jsonEncoder = encoder as? JsonEncoder ?: throw SerializationException("Attachment uploads are JSON only")
        jsonEncoder.encodeJsonElement(
            when (value) {
                is AidenAttachmentUpload.Image -> buildJsonObject {
                    put("name", value.name)
                    put("mimeType", value.mimeType)
                    put("kind", "image")
                    put("data", value.data)
                }
                is AidenAttachmentUpload.Text -> buildJsonObject {
                    put("name", value.name)
                    put("mimeType", value.mimeType)
                    put("kind", "text")
                    put("text", value.text)
                }
            }
        )
    }

    override fun deserialize(decoder: Decoder): AidenAttachmentUpload {
        val jsonDecoder = decoder as? JsonDecoder ?: throw SerializationException("Attachment uploads are JSON only")
        val root = jsonDecoder.decodeJsonElement() as? JsonObject
            ?: throw SerializationException("Expected attachment upload object")
        val kind = (root["kind"] as? JsonPrimitive)?.takeIf { it.isString }?.content
        fun requiredString(key: String): String {
            return (root[key] as? JsonPrimitive)?.takeIf { it.isString }?.content
                ?: throw SerializationException("Missing attachment upload field $key")
        }
        fun assertOnlyKeys(expected: Set<String>) {
            if (root.keys != expected) throw SerializationException("Unexpected attachment upload fields")
        }
        return when (kind) {
            "image" -> {
                assertOnlyKeys(setOf("name", "mimeType", "kind", "data"))
                AidenAttachmentUpload.Image(
                    name = requiredString("name"),
                    mimeType = requiredString("mimeType"),
                    data = requiredString("data")
                )
            }
            "text" -> {
                assertOnlyKeys(setOf("name", "mimeType", "kind", "text"))
                AidenAttachmentUpload.Text(
                    name = requiredString("name"),
                    mimeType = requiredString("mimeType"),
                    text = requiredString("text")
                )
            }
            else -> throw SerializationException("Unknown attachment upload kind")
        }
    }
}

typealias AidenMessageAttachmentUpload = AidenAttachmentUpload

object AidenAttachmentImageValidation {
    const val MAXIMUM_BYTES = 8 * 1_048_576
    const val MAXIMUM_DIMENSION = 16_384
    const val MAXIMUM_PIXELS = 40_000_000L

    fun validatedData(
        data: ByteArray,
        mimeType: String,
        declaredSize: Int? = null
    ): ByteArray? {
        if (data.isEmpty() || data.size > MAXIMUM_BYTES) return null
        if (declaredSize != null && declaredSize != data.size) return null
        if (!hasMatchingSignature(data, mimeType)) return null

        val (width, height) = readImageDimensions(data, mimeType) ?: return null
        if (width <= 0 || height <= 0 || width > MAXIMUM_DIMENSION || height > MAXIMUM_DIMENSION) return null
        if (width.toLong() * height.toLong() > MAXIMUM_PIXELS) return null
        return data
    }

    private fun hasMatchingSignature(data: ByteArray, mimeType: String): Boolean {
        return when (mimeType.lowercase()) {
            "image/png" -> {
                if (data.size < 20) return false
                val header = byteArrayOf(137.toByte(), 80, 78, 71, 13, 10, 26, 10)
                val trailer = byteArrayOf(0, 0, 0, 0, 73, 69, 78, 68, 174.toByte(), 66, 96, 130.toByte())
                for (i in 0..7) if (data[i] != header[i]) return false
                val start = data.size - 12
                for (i in 0..11) if (data[start + i] != trailer[i]) return false
                true
            }
            "image/jpeg" -> {
                if (data.size < 4) return false
                val headerMatch = (data[0] == 0xFF.toByte() && data[1] == 0xD8.toByte() && data[2] == 0xFF.toByte())
                val trailerMatch = (data[data.size - 2] == 0xFF.toByte() && data[data.size - 1] == 0xD9.toByte())
                headerMatch && trailerMatch
            }
            else -> false
        }
    }

    private fun readImageDimensions(data: ByteArray, mimeType: String): Pair<Int, Int>? {
        if (mimeType.equals("image/png", ignoreCase = true)) {
            if (data.size < 24) return null
            val ihdr = byteArrayOf(73, 72, 68, 82)
            for (i in 0..3) if (data[12 + i] != ihdr[i]) return null
            fun dimension(offset: Int): Int {
                return ((data[offset].toInt() and 0xFF) shl 24) or
                        ((data[offset + 1].toInt() and 0xFF) shl 16) or
                        ((data[offset + 2].toInt() and 0xFF) shl 8) or
                        (data[offset + 3].toInt() and 0xFF)
            }
            return Pair(dimension(16), dimension(20))
        } else if (mimeType.equals("image/jpeg", ignoreCase = true)) {
            var offset = 2
            while (offset + 8 < data.size) {
                if (data[offset] != 0xFF.toByte()) {
                    offset++
                    continue
                }
                val marker = data[offset + 1].toInt() and 0xFF
                if (marker == 0xC0 || marker == 0xC1 || marker == 0xC2) {
                    val height = ((data[offset + 5].toInt() and 0xFF) shl 8) or (data[offset + 6].toInt() and 0xFF)
                    val width = ((data[offset + 7].toInt() and 0xFF) shl 8) or (data[offset + 8].toInt() and 0xFF)
                    return Pair(width, height)
                }
                val length = ((data[offset + 2].toInt() and 0xFF) shl 8) or (data[offset + 3].toInt() and 0xFF)
                offset += 2 + length
            }
            return null
        }
        return null
    }
}

@Serializable
enum class AidenMessageOutcomeStatus {
    @SerialName("failed") FAILED,
    @SerialName("cancelled") CANCELLED
}

@Serializable
@Immutable
data class AidenMessageOutcome(
    val status: AidenMessageOutcomeStatus,
    val category: String? = null,
    val attempts: Int? = null,
    val retryExhausted: Boolean? = null
) {
    val isWireSafe: Boolean
        get() = (category == null || CATEGORIES.contains(category)) &&
                (attempts == null || attempts in 0..16)

    companion object {
        val CATEGORIES = setOf(
            "network", "timeout", "service_unavailable", "rate_limit", "authentication", "quota",
            "invalid_request", "context_window", "output_limit", "interrupted", "context_management",
            "unknown"
        )
    }
}

@Serializable
enum class AidenAgentStepStatus {
    @SerialName("pending") PENDING,
    @SerialName("awaiting_approval") AWAITING_APPROVAL,
    @SerialName("running") RUNNING,
    @SerialName("completed") COMPLETED,
    @SerialName("failed") FAILED,
    @SerialName("blocked") BLOCKED,
    @SerialName("cancelled") CANCELLED;

    val isActive: Boolean
        get() = this == PENDING || this == AWAITING_APPROVAL || this == RUNNING

    val isIssue: Boolean
        get() = this == FAILED || this == BLOCKED || this == CANCELLED
}

/** Patterns compiled once; transcript validation runs on every streamed frame. */
private object AidenChatPatterns {
    val DRIVE_PREFIX = Regex("^[A-Za-z]:/")
    val TOOL_STEP_ID = Regex("^tool-[1-9][0-9]*$")
    val TOOL_CALL_ID = Regex("^call-[1-9][0-9]*$")
    val THINKING_STEP_ID = Regex("^think-[1-9][0-9]*$")
    val WHITESPACE = Regex("\\s+")
}

@Serializable
@Immutable
data class AidenProducedFile(val relativePath: String, val operation: String, val bytes: Long) {
    fun isValid(toolName: String?): Boolean {
        val expected = when (toolName) { "write_file" -> "written"; "edit_file" -> "edited"; else -> return false }
        return operation == expected && relativePath.isNotEmpty() && relativePath.codePointCount(0, relativePath.length) <= 240 &&
            !relativePath.startsWith("/") && !relativePath.startsWith("~") &&
            !AidenChatPatterns.DRIVE_PREFIX.containsMatchIn(relativePath) &&
            relativePath.none { it.code < 32 || it.code == 127 || it == '\\' } &&
            relativePath.split('/').none { it.isEmpty() || it == "." || it == ".." } && bytes in 0..1_000_000_000
    }
}

@Serializable
@Immutable
data class AidenAgentLineChanges(
    val additions: Int,
    val deletions: Int
)

@Serializable
@Immutable
data class AidenAgentStep(
    val id: String,
    val order: Int,
    val kind: Kind,
    val toolCallId: String? = null,
    val toolName: String? = null,
    val label: String? = null,
    val status: AidenAgentStepStatus? = null,
    val startedAt: Double,
    val updatedAt: Double,
    val finishedAt: Double? = null,
    val contentOffset: Int? = null,
    val reasoningStartOffset: Int? = null,
    val reasoningEndOffset: Int? = null,
    val durationMs: Double? = null,
    val target: String? = null,
    val detail: String? = null,
    val lineChanges: AidenAgentLineChanges? = null,
    val producedFile: AidenProducedFile? = null,
    /** Decoded leniently: a malformed recap is dropped, never the step. */
    @Serializable(with = AidenQuestionnaireRecapSerializer::class)
    val questionnaire: AidenQuestionnaireRecap? = null,
    /** Decoded leniently: a malformed recap is dropped, never the step. */
    @Serializable(with = AidenWebExtractRecapSerializer::class)
    val extraction: AidenWebExtractRecap? = null,
    /** Decoded leniently: a malformed recap is dropped, never the step (revision 46). */
    @Serializable(with = AidenBrowserRecordingRecapSerializer::class)
    val recording: AidenBrowserRecordingRecap? = null,
    /**
     * Contract revision 62: `true` only on a cancelled tool step the Mac
     * cancelled because the person pressed Stop. Any other value reads as
     * null without rejecting the step.
     */
    @Serializable(with = AidenTolerantTrueSerializer::class)
    val stoppedByUser: Boolean? = null
) {
    @Serializable
    enum class Kind {
        @SerialName("tool") TOOL,
        @SerialName("thinking") THINKING
    }

    val isActive: Boolean
        get() = if (kind == Kind.THINKING) finishedAt == null else status?.isActive == true

    /**
     * The recap the transcript shows in place of this step's activity line:
     * only a completed `ask_user_question` call carries one. A recap on any
     * other step is ignored, and that step stays an ordinary activity line.
     */
    val questionnaireRecap: AidenQuestionnaireRecap?
        get() = questionnaire?.takeIf {
            kind == Kind.TOOL && toolName == AidenQuestionnaireRecap.TOOL_NAME &&
                status == AidenAgentStepStatus.COMPLETED && it.isValid
        }

    /**
     * The values a completed `web_fetch` extract call read, shown under its
     * activity line. A recap on any other step is ignored. Unlike a
     * questionnaire, the step stays an activity line too.
     */
    val extractionRecap: AidenWebExtractRecap?
        get() = extraction?.takeIf {
            kind == Kind.TOOL && toolName == AidenWebExtractRecap.TOOL_NAME &&
                status == AidenAgentStepStatus.COMPLETED && it.isValid
        }

    /**
     * The video a completed `browser_recording_stop` saved, shown as a playable
     * card under its activity line. A recap on any other step is ignored, and
     * the step stays an activity line either way.
     */
    val recordingRecap: AidenBrowserRecordingRecap?
        get() = recording?.takeIf {
            kind == Kind.TOOL && toolName == AidenBrowserRecordingRecap.TOOL_NAME &&
                status == AidenAgentStepStatus.COMPLETED && it.isValid
        }
}

@Immutable
data class AidenChronologicalRow(
    val id: String,
    val kind: Kind,
    val text: String = "",
    val steps: List<AidenAgentStep> = emptyList(),
    /** Set on a [Kind.QUESTIONNAIRE] row: the owner's answers, at the step's position. */
    val questionnaire: AidenQuestionnaireRecap? = null,
    /** Set on an [Kind.EXTRACTION] row: the values a page read, after the line that read them. */
    val extraction: AidenWebExtractRecap? = null,
    /** Set on a [Kind.RECORDING] row: the video a browser recording saved, after the line that saved it. */
    val recording: AidenBrowserRecordingRecap? = null,
    /** Set on [Kind.VISUAL] rows: the inline visual drawn at this point of the reply. */
    val visual: AidenChatVisual? = null,
    /** Set on [Kind.IMAGES] rows: the images the step above produced (contract revision 44). */
    val images: List<AidenMessageAttachment> = emptyList(),
    /** Set on [Kind.IMAGE_SLOT] rows: the live `generate_image` call whose placeholder sits here. */
    val imageSlot: String? = null
) {
    enum class Kind { TEXT, REASONING, TOOL, QUESTIONNAIRE, EXTRACTION, RECORDING, VISUAL, IMAGES, IMAGE_SLOT }
}

object AidenChronologicalProjection {
    /**
     * The reply in reading order. Each of [visuals] follows the tool step whose
     * `toolCallId` drew it (a run of same-offset tool steps splits there), and
     * visuals no step claims trail at the end. A live reply passes no visuals:
     * snapshots exist only once the reply commits. Each of [images] likewise
     * follows the step that produced it; an image no step claims gets no row
     * and stays in the attachment strip after the reply ([placedImageIds]). [imageSlots]
     * are the live reply's placeholder calls: each gets an [AidenChronologicalRow.Kind.IMAGE_SLOT]
     * row beneath its step, split the same way its image will be once the reply commits.
     */
    fun rows(
        text: String,
        reasoning: String,
        timeline: AidenGenerationTimeline?,
        visuals: List<AidenChatVisual> = emptyList(),
        images: List<AidenMessageAttachment> = emptyList(),
        imageSlots: List<String> = emptyList()
    ): List<AidenChronologicalRow>? {
        if (timeline == null || !timeline.isRendererSafe(text.length, reasoning.length)) return null
        var reasoningCursor = 0
        var hasSpan = false
        for (step in timeline.steps.filter { it.kind == AidenAgentStep.Kind.THINKING }) {
            val start = step.reasoningStartOffset ?: continue
            val end = step.reasoningEndOffset ?: if (step.finishedAt == null) reasoning.length else return null
            if (start < reasoningCursor || end < start || reasoning.substring(reasoningCursor, start).isNotBlank()) return null
            reasoningCursor = end
            hasSpan = true
        }
        if ((reasoning.isNotEmpty() && !hasSpan) || reasoning.substring(reasoningCursor).isNotBlank()) return null
        val steps = timeline.steps
        val toolCallIds = steps.mapNotNullTo(HashSet()) { step ->
            step.toolCallId.takeIf { step.kind == AidenAgentStep.Kind.TOOL }
        }
        val visualsByCall = visuals.filter { it.toolCallId in toolCallIds }.groupBy { it.toolCallId }
        val imagesByCall = images.filter { it.placedToolCallId in toolCallIds }.groupBy { it.placedToolCallId }
        val result = mutableListOf<AidenChronologicalRow>()
        fun emitVisuals(drawn: List<AidenChatVisual>) {
            drawn.forEach { result += AidenChronologicalRow("visual-${it.id}", AidenChronologicalRow.Kind.VISUAL, visual = it) }
        }
        val emittedCalls = HashSet<String>()
        var cursor = 0
        var index = 0
        while (index < steps.size) {
            val step = steps[index]
            val offset = step.contentOffset ?: return null
            if (offset > cursor) {
                val slice = text.substring(cursor, offset)
                if (slice.isNotBlank()) result += AidenChronologicalRow("text-$cursor", AidenChronologicalRow.Kind.TEXT, slice)
            }
            if (step.kind == AidenAgentStep.Kind.THINKING) {
                val start = step.reasoningStartOffset
                val end = step.reasoningEndOffset ?: reasoning.length
                val slice = if (start == null) "" else reasoning.substring(start, end)
                result += AidenChronologicalRow(
                    "reasoning-${step.id}", AidenChronologicalRow.Kind.REASONING, slice, listOf(step)
                )
                index++
            } else if (step.questionnaireRecap != null) {
                // An answered questionnaire reads as its recap, not as an activity line.
                result += AidenChronologicalRow(
                    "questionnaire-${step.id}", AidenChronologicalRow.Kind.QUESTIONNAIRE,
                    steps = listOf(step), questionnaire = step.questionnaireRecap
                )
                index++
            } else {
                val group = mutableListOf<AidenAgentStep>()
                var drawn: List<AidenChatVisual> = emptyList()
                var produced: List<AidenMessageAttachment> = emptyList()
                var slot: String? = null
                while (index < steps.size && steps[index].kind == AidenAgentStep.Kind.TOOL &&
                    steps[index].questionnaireRecap == null && steps[index].contentOffset == offset
                ) {
                    val step = steps[index++]
                    group += step
                    val callId = step.toolCallId
                    val fresh = callId != null && emittedCalls.add(callId)
                    drawn = if (fresh) visualsByCall[callId].orEmpty() else emptyList()
                    produced = if (fresh) imagesByCall[callId].orEmpty() else emptyList()
                    slot = callId?.takeIf { fresh && it in imageSlots }
                    // A step that drew a visual, produced an image or holds a placeholder closes its group.
                    if (drawn.isNotEmpty() || produced.isNotEmpty() || slot != null) break
                }
                result += AidenChronologicalRow("tool-${group.first().id}", AidenChronologicalRow.Kind.TOOL, steps = group)
                // Values a page read in extract mode follow the line that read them.
                group.forEach { grouped ->
                    grouped.extractionRecap?.let { recap ->
                        result += AidenChronologicalRow(
                            "extraction-${grouped.id}", AidenChronologicalRow.Kind.EXTRACTION,
                            steps = listOf(grouped), extraction = recap
                        )
                    }
                    // So does the video a browser recording saved.
                    grouped.recordingRecap?.let { recap ->
                        result += AidenChronologicalRow(
                            "recording-${grouped.id}", AidenChronologicalRow.Kind.RECORDING,
                            steps = listOf(grouped), recording = recap
                        )
                    }
                }
                emitVisuals(drawn)
                slot?.let { result += AidenChronologicalRow("image-slot-$it", AidenChronologicalRow.Kind.IMAGE_SLOT, imageSlot = it) }
                if (produced.isNotEmpty()) {
                    result += AidenChronologicalRow("images-${group.first().id}", AidenChronologicalRow.Kind.IMAGES, images = produced)
                }
            }
            cursor = offset
        }
        if (cursor < text.length) {
            val slice = text.substring(cursor)
            if (slice.isNotBlank()) result += AidenChronologicalRow("text-$cursor", AidenChronologicalRow.Kind.TEXT, slice)
        }
        emitVisuals(visuals.filter { it.toolCallId !in toolCallIds })
        return result
    }

    /** Placeholder calls [rows] drew beneath their steps; the rest stay after the reply. */
    fun placedImageSlots(rows: List<AidenChronologicalRow>): Set<String> =
        rows.mapNotNullTo(HashSet()) { it.imageSlot }

    /** Ids of the images [rows] drew beneath their steps; the attachment strip leaves them out. */
    fun placedImageIds(rows: List<AidenChronologicalRow>): Set<String> =
        rows.flatMapTo(HashSet()) { row -> row.images.map { it.id } }
}

@Serializable
enum class AidenGenerationTimelineStatus {
    @SerialName("running") RUNNING,
    @SerialName("completed") COMPLETED,
    @SerialName("failed") FAILED,
    @SerialName("cancelled") CANCELLED
}

@Serializable
enum class AidenGenerationCancellationOrigin {
    @SerialName("user_stop") USER_STOP,
    @SerialName("chat_deletion") CHAT_DELETION,
    @SerialName("workspace_authority_change") WORKSPACE_AUTHORITY_CHANGE,
    @SerialName("computer_use_disabled") COMPUTER_USE_DISABLED,
    @SerialName("scheduled_task_cancel") SCHEDULED_TASK_CANCEL,
    @SerialName("application_shutdown") APPLICATION_SHUTDOWN
}

@Serializable
@Immutable
data class AidenGenerationClaimCheck(
    val kind: Kind,
    val stepIds: List<String>
) {
    @Serializable
    enum class Kind {
        @SerialName("unverified_success") UNVERIFIED_SUCCESS
    }
}

@Serializable
@Immutable
data class AidenGenerationTimeline(
    val version: Int,
    val generationId: String,
    val status: AidenGenerationTimelineStatus,
    val startedAt: Double,
    val finishedAt: Double? = null,
    val steps: List<AidenAgentStep>,
    val cancellationOrigin: AidenGenerationCancellationOrigin? = null,
    val claimCheck: AidenGenerationClaimCheck? = null
) {
    /**
     * Display-only: a tool call the person ended with Stop. The Mac marks
     * exactly the calls it cancelled because of Stop with `stoppedByUser`
     * (revision 62), so the call stopping is what they asked for, not a
     * problem to review. A call cancelled for any other reason (an earlier
     * agent detach, app shutdown, chat deletion, a scheduled task's cancel)
     * carries no mark and keeps the cancelled treatment, even in a run the
     * person later stopped, and so does a call the claim check names.
     * `isIssue` and the claim-check validation below still count every
     * cancelled call. Matches desktop's `isStoppedByUser`.
     */
    fun isStoppedByUser(step: AidenAgentStep): Boolean =
        step.kind == AidenAgentStep.Kind.TOOL &&
            step.status == AidenAgentStepStatus.CANCELLED &&
            step.stoppedByUser == true &&
            claimCheck?.stepIds?.contains(step.id) != true

    /** The steps [isStoppedByUser] matches, for rows drawn away from the timeline. */
    val userStoppedStepIds: Set<String>
        get() = steps.filter(::isStoppedByUser).mapTo(mutableSetOf()) { it.id }

    /** Issues the activity header counts; calls the person stopped are not issues. */
    val issueCount: Int
        get() = steps.count {
            it.kind == AidenAgentStep.Kind.TOOL && it.status?.isIssue == true && !isStoppedByUser(it)
        }

    fun isRendererSafe(contentLength: Int? = null, reasoningLength: Int? = null): Boolean {
        if (version !in 1..3 || generationId.isEmpty() || generationId.length > 128 ||
            !isSafeIdentifier(generationId) || steps.size > 200 ||
            !startedAt.isFinite() || startedAt < 0 ||
            (finishedAt != null && (!finishedAt.isFinite() || finishedAt < 0)) ||
            (cancellationOrigin != null && status != AidenGenerationTimelineStatus.CANCELLED)
        ) return false

        var previousOffset = 0
        var previousReasoningEndOffset = 0
        for ((index, step) in steps.withIndex()) {
            if (step.order != index || step.order !in 0..199 ||
                !step.startedAt.isFinite() || !step.updatedAt.isFinite() ||
                step.startedAt < 0 || step.updatedAt < 0 ||
                (step.finishedAt != null && (!step.finishedAt.isFinite() || step.finishedAt < 0)) ||
                (step.contentOffset != null && (step.contentOffset < 0 || step.contentOffset > AidenRemoteProtocol.MAX_SAFE_INTEGER)) ||
                (step.durationMs != null && (!step.durationMs.isFinite() || step.durationMs < 0)) ||
                (step.label != null && (step.label.isEmpty() || step.label.length > 120)) ||
                (step.toolName != null && (step.toolName.isEmpty() || step.toolName.length > 80)) ||
                (step.detail != null && (step.detail.isEmpty() || step.detail.length > 120 || step.detail.any { it.code < 32 || it.code == 127 })) ||
                (step.target != null && !isValidTarget(step.target)) ||
                (step.producedFile != null && (step.kind != AidenAgentStep.Kind.TOOL || step.status != AidenAgentStepStatus.COMPLETED || !step.producedFile.isValid(step.toolName))) ||
                (step.lineChanges != null && (
                    version != 3 ||
                    step.kind != AidenAgentStep.Kind.TOOL ||
                    (step.toolName != "write_file" && step.toolName != "edit_file") ||
                    step.status != AidenAgentStepStatus.COMPLETED ||
                    step.lineChanges.additions !in 0..100_000_000 ||
                    step.lineChanges.deletions !in 0..100_000_000
                )) ||
                // Revision 62 marks stopped calls only in version 3 timelines;
                // an older timeline carrying the mark is invalid, as on desktop.
                (step.stoppedByUser != null && version != 3)
            ) return false

            if (version == 3) {
                val offset = step.contentOffset ?: return false
                if (offset < previousOffset || (contentLength != null && offset > contentLength)) return false
                previousOffset = offset
                if (step.kind == AidenAgentStep.Kind.THINKING) {
                    val start = step.reasoningStartOffset
                    val end = step.reasoningEndOffset
                    if (start != null) {
                        if (start < previousReasoningEndOffset || start > AidenRemoteProtocol.MAX_SAFE_INTEGER ||
                            (reasoningLength != null && start > reasoningLength) ||
                            (end == null && step.finishedAt != null)) return false
                        if (end != null) {
                            if (end < start || end > AidenRemoteProtocol.MAX_SAFE_INTEGER ||
                                (reasoningLength != null && end > reasoningLength)) return false
                            previousReasoningEndOffset = end
                        }
                    } else if (end != null) return false
                }
            } else if (step.reasoningStartOffset != null || step.reasoningEndOffset != null) {
                return false
            }

            when (step.kind) {
                AidenAgentStep.Kind.TOOL -> {
                    if (!step.id.matches(AidenChatPatterns.TOOL_STEP_ID) || step.id.length > 128 ||
                        step.toolCallId == null || step.toolCallId.length > 128 ||
                        !step.toolCallId.matches(AidenChatPatterns.TOOL_CALL_ID) ||
                        step.toolName == null || step.label == null || step.status == null
                    ) return false
                }
                AidenAgentStep.Kind.THINKING -> {
                    if (version == 1 || step.id.length > 128 || !step.id.matches(AidenChatPatterns.THINKING_STEP_ID)) {
                        return false
                    }
                }
            }
        }

        if (claimCheck != null) {
            val issueStepIDs = steps.filter { it.kind == AidenAgentStep.Kind.TOOL && it.status?.isIssue == true }
                .map { it.id }.toSet()
            if (status == AidenGenerationTimelineStatus.RUNNING ||
                claimCheck.stepIds.size !in 1..20 ||
                claimCheck.stepIds.toSet().size != claimCheck.stepIds.size ||
                !claimCheck.stepIds.all { issueStepIDs.contains(it) }
            ) return false
        }

        return true
    }

    private fun isValidTarget(target: String): Boolean {
        if (target.isEmpty() || target.length > 240) return false
        val normalized = target.replace('\\', '/')
        val hasDrivePrefix = normalized.length >= 3 && normalized[1] == ':' && normalized[0].isLetter() && normalized[2] == '/'
        return !normalized.startsWith("/") && !normalized.startsWith("~") && !hasDrivePrefix && !normalized.split("/").contains("..")
    }

    private fun isSafeIdentifier(value: String): Boolean {
        return value.all { c -> c in '0'..'9' || c in 'A'..'Z' || c in 'a'..'z' || c == '-' || c == '.' || c == ':' || c == '_' }
    }
}

object AidenAgentActivityPresentation {
    const val RENDER_ARTIFACT_TOOL_NAME = "render_artifact"

    private val verbs = mapOf(
        "read_file" to Pair("Reading", "Read"),
        "list_dir" to Pair("Listing", "Listed"),
        "glob" to Pair("Searching files", "Searched files"),
        "grep" to Pair("Grepping", "Grepped"),
        "write_file" to Pair("Writing", "Wrote"),
        "edit_file" to Pair("Editing", "Edited"),
        "run_command" to Pair("Running", "Ran"),
        "web_search" to Pair("Searching the web", "Searched the web"),
        "schedule_task" to Pair("Scheduling", "Scheduled"),
        "edit_automation" to Pair("Editing automation", "Edited automation"),
        "computer_use" to Pair("Using Computer Use", "Used Computer Use"),
        "browser" to Pair("Loading browser tools", "Loaded browser tools"),
        "browser_status" to Pair("Checking browser", "Checked browser"),
        "browser_open" to Pair("Opening browser", "Opened browser"),
        "browser_navigate" to Pair("Navigating browser", "Navigated browser"),
        "browser_resize" to Pair("Resizing browser", "Resized browser"),
        "browser_set_appearance" to Pair("Setting browser appearance", "Set browser appearance"),
        "browser_snapshot" to Pair("Inspecting browser", "Inspected browser"),
        "browser_click" to Pair("Clicking in browser", "Clicked in browser"),
        "browser_type" to Pair("Typing in browser", "Typed in browser"),
        "browser_press" to Pair("Pressing browser keys", "Pressed browser keys"),
        "browser_scroll" to Pair("Scrolling browser", "Scrolled browser"),
        "browser_evaluate" to Pair("Evaluating page", "Evaluated page"),
        "browser_wait_for" to Pair("Waiting for page", "Waited for page"),
        "browser_recording_start" to Pair("Starting browser recording", "Started browser recording"),
        "browser_recording_stop" to Pair("Stopping browser recording", "Stopped browser recording"),
        "device_list" to Pair("Listing simulators", "Listed simulators"),
        "device_open" to Pair("Opening simulator", "Opened simulator"),
        "device_screenshot" to Pair("Taking simulator screenshot", "Took simulator screenshot"),
        "device_close" to Pair("Closing simulator", "Closed simulator"),
        "vcc_recall" to Pair("Recalling chat history", "Recalled chat history"),
        "compact_context" to Pair("Compacting context", "Compacted context"),
        "generate_image" to Pair("Generating image", "Generated image"),
        // Activity an ACP agent (for example, Google Antigravity) ran itself.
        "delete_file" to Pair("Deleting", "Deleted"),
        "move_file" to Pair("Moving", "Moved"),
        "web_fetch" to Pair("Fetching web page", "Fetched web page"),
        "agent_subagents" to Pair("Running subagents", "Ran subagents"),
        "agent_tool" to Pair("Using an agent tool", "Used an agent tool"),
        "agent_context_rebuilt" to Pair("Starting a fresh agent session", "Started a fresh agent session")
    )

    /** Exactly one compaction: its line carries every metric. Repeated compactions
     *  keep the trail so each run's metrics stay reachable. */
    fun isCompactContextOnly(steps: List<AidenAgentStep>): Boolean {
        val only = steps.singleOrNull() ?: return false
        return only.kind == AidenAgentStep.Kind.TOOL && only.toolName == "compact_context"
    }

    fun duration(milliseconds: Double?): String {
        if (milliseconds == null || milliseconds < 2_000.0) return "briefly"
        val seconds = Math.round(milliseconds / 1_000.0).toInt()
        if (seconds < 60) return "for ${seconds}s"
        val minutes = seconds / 60
        val remainder = seconds % 60
        return if (remainder == 0) "for ${minutes}m" else "for ${minutes}m ${remainder}s"
    }

    fun hasActiveThinkingStep(timeline: AidenGenerationTimeline?): Boolean {
        if (timeline == null || timeline.status != AidenGenerationTimelineStatus.RUNNING) return false
        for (step in timeline.steps.asReversed()) {
            if (step.kind == AidenAgentStep.Kind.TOOL) return false
            return step.finishedAt == null
        }
        return false
    }

    fun hasActiveToolStep(timeline: AidenGenerationTimeline?, toolName: String): Boolean {
        if (timeline == null || timeline.status != AidenGenerationTimelineStatus.RUNNING) return false
        return timeline.steps.any { step ->
            step.kind == AidenAgentStep.Kind.TOOL && step.toolName == toolName && step.status?.isActive == true
        }
    }

    fun reasoningLabel(timeline: AidenGenerationTimeline?, active: Boolean): String {
        if (active) return "Thinking"
        val durationMs = timeline?.steps
            ?.filter { it.kind == AidenAgentStep.Kind.THINKING }
            ?.mapNotNull { it.durationMs }
            ?.sum()
            ?.takeIf { it > 0.0 }
        return "Thought ${duration(durationMs)}"
    }

    fun visualizingLabel(timeline: AidenGenerationTimeline?): String? {
        return if (hasActiveToolStep(timeline, RENDER_ARTIFACT_TOOL_NAME)) "Visualizing" else null
    }

    /** The leading mark on an activity row. */
    enum class StepMark { DONE, ISSUE, STOPPED }

    /**
     * A call the person stopped gets a neutral stop mark instead of the
     * issue mark every other failed, denied or cancelled call keeps.
     */
    fun stepMark(step: AidenAgentStep, stoppedByUser: Boolean = false): StepMark = when {
        stoppedByUser && step.status == AidenAgentStepStatus.CANCELLED -> StepMark.STOPPED
        step.status?.isIssue == true -> StepMark.ISSUE
        else -> StepMark.DONE
    }

    fun line(step: AidenAgentStep, stoppedByUser: Boolean = false): String {
        if (step.kind == AidenAgentStep.Kind.THINKING) {
            return if (step.isActive) "Thinking" else "Thought ${duration(step.durationMs)}"
        }
        val label = step.label ?: "Tool"
        // Matches desktop: a pending call is still being prepared (its
        // arguments may be streaming), so name the tool instead of claiming work.
        if (step.status == AidenAgentStepStatus.PENDING) return "Preparing $label"
        val pair = verbs[step.toolName ?: ""]
        val verb = when (step.status) {
            AidenAgentStepStatus.PENDING, AidenAgentStepStatus.RUNNING -> pair?.first ?: label
            AidenAgentStepStatus.COMPLETED -> pair?.second ?: label
            AidenAgentStepStatus.AWAITING_APPROVAL -> "$label needs approval"
            AidenAgentStepStatus.FAILED -> "$label failed"
            AidenAgentStepStatus.BLOCKED -> "$label denied"
            AidenAgentStepStatus.CANCELLED -> if (stoppedByUser) "$label stopped" else "$label cancelled"
            null -> label
        }
        val obj: String? = if (step.toolName == "grep" && step.detail != null && step.target != null) {
            "${step.detail} in ${step.target}"
        } else {
            step.detail ?: step.target
        }
        return if (obj != null) "$verb $obj" else verb
    }

    /**
     * The timeline without answered questionnaires, which the transcript shows
     * as their recap instead of as activity, so they leave the activity list
     * and its tool-call tally.
     */
    fun activityTimeline(timeline: AidenGenerationTimeline): AidenGenerationTimeline {
        if (timeline.steps.none { it.questionnaireRecap != null }) return timeline
        return timeline.copy(steps = timeline.steps.filter { it.questionnaireRecap == null })
    }

    /**
     * Tool steps a fallback live transcript lists. The stream's own tool rows
     * carry `tool_N` ids that never match a step's `toolCallId`, so once the
     * timeline knows the calls it is the one source. Questionnaires are left
     * out: they render as their recap.
     */
    fun liveToolSteps(timeline: AidenGenerationTimeline?): List<AidenAgentStep> =
        timeline?.steps.orEmpty().filter { it.kind == AidenAgentStep.Kind.TOOL && it.questionnaireRecap == null }

    /** Settled questionnaires, in timeline order, for a fallback transcript's recap cards. */
    fun questionnaireSteps(timeline: AidenGenerationTimeline?): List<AidenAgentStep> =
        timeline?.steps.orEmpty().filter { it.questionnaireRecap != null }

    /**
     * Pages read in extract mode, in timeline order, for a fallback transcript
     * that shows their values after the activity list. The steps stay in it.
     */
    fun extractionSteps(timeline: AidenGenerationTimeline?): List<AidenAgentStep> =
        timeline?.steps.orEmpty().filter { it.extractionRecap != null }

    /**
     * Browser recordings, in timeline order, for a fallback transcript that shows
     * their cards after the activity list. The steps stay in it.
     */
    fun recordingSteps(timeline: AidenGenerationTimeline?): List<AidenAgentStep> =
        timeline?.steps.orEmpty().filter { it.recordingRecap != null }

    /**
     * Whether a fallback live transcript lists the stream's own tool rows. Once
     * the timeline has a tool step, its rows or a recap card already show each
     * call, so the live rows would only repeat them.
     */
    fun showsLiveToolRows(tools: List<AidenLiveTool>, timeline: AidenGenerationTimeline?): Boolean =
        tools.isNotEmpty() && timeline?.steps.orEmpty().none { it.kind == AidenAgentStep.Kind.TOOL }

    fun summary(timeline: AidenGenerationTimeline): String {
        val toolSteps = timeline.steps.filter { it.kind == AidenAgentStep.Kind.TOOL && it.questionnaireRecap == null }
        if (toolSteps.isEmpty()) {
            return if (timeline.status == AidenGenerationTimelineStatus.RUNNING) "Thinking"
            else "Thought ${duration(timeline.steps.mapNotNull { it.durationMs }.sum())}"
        }
        val running = timeline.status == AidenGenerationTimelineStatus.RUNNING
        // Matches desktop: a denied or blocked call never ran, so it is
        // counted as skipped. A call still waiting for approval is not counted yet.
        val skipped = toolSteps.filter { it.status == AidenAgentStepStatus.BLOCKED }
        val tools = toolSteps.filter {
            it.status != AidenAgentStepStatus.BLOCKED && it.status != AidenAgentStepStatus.AWAITING_APPROVAL
        }
        val files = tools.count { it.toolName == "read_file" }
        val searches = tools.count { it.toolName == "grep" || it.toolName == "glob" }
        val directories = tools.count { it.toolName == "list_dir" }
        val commands = tools.count { it.toolName == "run_command" }
        val changes = tools.count { it.toolName == "write_file" || it.toolName == "edit_file" }
        val web = tools.count { it.toolName == "web_search" }
        val pages = tools.count { it.toolName == "web_fetch" }
        val mac = tools.count { it.toolName == "computer_use" }
        val compactions = tools.count { it.toolName == "compact_context" }
        val tallied = setOf(
            "read_file", "grep", "glob", "list_dir", "run_command", "write_file", "edit_file",
            "web_search", "web_fetch", "computer_use", "compact_context"
        )
        val other = tools.count { step ->
            val toolName = step.toolName ?: return@count true
            !tallied.contains(toolName)
        }
        val clauses = mutableListOf<String>()
        val exploredList = listOfNotNull(
            if (files > 0) "$files file${if (files == 1) "" else "s"}" else null,
            if (searches > 0) "$searches search${if (searches == 1) "" else "es"}" else null,
            if (directories > 0) "$directories director${if (directories == 1) "y" else "ies"}" else null
        )
        if (exploredList.isNotEmpty()) {
            clauses.add("${if (running) "Exploring" else "Explored"} ${exploredList.joinToString(", ")}")
        }
        if (changes > 0) clauses.add("${if (running) "editing" else "edited"} $changes file${if (changes == 1) "" else "s"}")
        if (commands > 0) clauses.add("${if (running) "running" else "ran"} $commands command${if (commands == 1) "" else "s"}")
        if (web > 0) clauses.add("$web web search${if (web == 1) "" else "es"}")
        if (pages > 0) clauses.add("$pages web page${if (pages == 1) "" else "s"}")
        if (mac > 0) clauses.add("$mac Computer Use action${if (mac == 1) "" else "s"}")
        if (compactions > 0) clauses.add(if (running) "compacting context" else "compacted context")
        if (other > 0) clauses.add("$other tool call${if (other == 1) "" else "s"}")
        if (skipped.isNotEmpty()) {
            val noun = when {
                skipped.all { it.toolName == "run_command" } -> "command"
                skipped.all { it.toolName == "write_file" || it.toolName == "edit_file" } -> "file change"
                else -> "action"
            }
            clauses.add("skipped ${skipped.size} $noun${if (skipped.size == 1) "" else "s"}")
        }
        if (clauses.isEmpty()) return if (running) "Waiting for approval" else "No activity"
        val sentence = clauses.joinToString(", ")
        return if (exploredList.isEmpty() && sentence.isNotEmpty()) {
            sentence.replaceFirstChar { if (it.isLowerCase()) it.titlecase() else it.toString() }
        } else {
            sentence
        }
    }
}

@Serializable
@Immutable
data class AidenChatMessage(
    val id: String,
    val role: AidenChatRole,
    val text: String,
    val reasoning: String? = null,
    val attachments: List<AidenMessageAttachment>? = null,
    val htmlArtifacts: List<AidenHtmlArtifact>? = null,
    @Serializable(with = AidenAppPanelsSerializer::class) val appPanels: List<AidenAppControlPanel>? = null,
    @Serializable(with = AidenAppProposalsSerializer::class) val appProposals: List<AidenAppProposalRef>? = null,
    /**
     * Inline visuals in reply order (contract revision 28). Entries this
     * version cannot use are dropped; the message itself survives.
     */
    @Serializable(with = AidenChatVisualListSerializer::class)
    val visuals: List<AidenChatVisual>? = null,
    val outcome: AidenMessageOutcome? = null,
    val timeline: AidenGenerationTimeline? = null,
    /**
     * Additive in contract revision 60: `"voice"` on a user message Aiden Live
     * sent for the person on the Mac. Kept as a plain string so a value this
     * version does not know never rejects the message; [isByVoice] reads it.
     */
    @Serializable(with = AidenTolerantStringSerializer::class)
    val inputSource: String? = null,
    @Serializable(with = InstantIso8601Serializer::class) val createdAt: Instant
) {
    /** Aiden Live sent this message for the person on the Mac ("By voice"). */
    val isByVoice: Boolean
        get() = role == AidenChatRole.USER && inputSource == VOICE_INPUT_SOURCE

    /**
     * Assistant output the host counts toward `lastAssistantAt`
     * (`chat-store-core.ts` `metaOf`): visible text, attachments, artifacts,
     * visuals or app panels, or a failed turn even with nothing visible.
     */
    val isInboxReply: Boolean
        get() = role == AidenChatRole.ASSISTANT && (
            text.isNotBlank() || !attachments.isNullOrEmpty() || !htmlArtifacts.isNullOrEmpty() ||
                !visuals.isNullOrEmpty() || !appPanels.isNullOrEmpty() || !appProposals.isNullOrEmpty() ||
                outcome?.status == AidenMessageOutcomeStatus.FAILED ||
                timeline?.status == AidenGenerationTimelineStatus.FAILED
            )
    val isReadAloudEligible: Boolean get() = role == AidenChatRole.ASSISTANT && outcome == null &&
        (timeline == null || timeline.status == AidenGenerationTimelineStatus.COMPLETED) && text.isNotBlank()
    val isWireSafe: Boolean
        get() = id.isNotEmpty() &&
                id.length <= AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH &&
                text.codePointCount(0, text.length) <= AidenRemoteProtocol.MAX_TEXT_LENGTH &&
                (reasoning == null || (role == AidenChatRole.ASSISTANT && reasoning.isNotEmpty() && reasoning.length <= 100_000)) &&
                (attachments?.size ?: 0) <= 20 &&
                (attachments?.all { it.isWireSafe } ?: true) &&
                (htmlArtifacts?.size ?: 0) <= 40 &&
                (htmlArtifacts?.all { it.isWireSafe } ?: true) &&
                (visuals?.size ?: 0) <= AidenChatVisual.MAX_PER_MESSAGE &&
                (visuals?.all { it.isWireSafe } ?: true) &&
                (outcome?.isWireSafe ?: true) &&
                (timeline?.isRendererSafe(text.length, reasoning?.length) ?: true)

    companion object {
        const val VOICE_INPUT_SOURCE = "voice"
    }
}


@Serializable
@Immutable
data class AidenHtmlArtifact(
    val id: String,
    val title: String
) {
    val isWireSafe: Boolean
        get() = id.isNotEmpty() &&
                id.length <= 256 &&
                title.isNotEmpty() &&
                title.length <= 120
}

/**
 * One inline visual of an assistant reply (contract revision 28): a native
 * `render_ui` visual or a sandboxed `render_artifact` HTML visual. Phones never
 * draw it; they show the Mac's snapshot image, else [fallbackText], else [title].
 */
@Serializable
@Immutable
data class AidenChatVisual(
    val id: String,
    /** `ui` or `html`; kept as a string so an unknown kind drops only this visual. */
    val kind: String,
    val title: String,
    /** The timeline tool step that drew this visual. */
    val toolCallId: String? = null,
    /** A text description of a native visual. */
    val fallbackText: String? = null,
    /** An image attachment on the same message holding the Mac's snapshot. */
    val snapshotAttachmentId: String? = null,
    /** `wide`, or absent. */
    val layout: String? = null
) {
    val isWireSafe: Boolean
        get() = IDENTIFIER.matches(id) &&
                (kind == KIND_UI || kind == KIND_HTML) &&
                title.isNotEmpty() && title.trim() == title &&
                title.codePointCount(0, title.length) <= MAX_TITLE_LENGTH &&
                (toolCallId == null || (toolCallId.length <= 128 && toolCallId.matches(AidenChatPatterns.TOOL_CALL_ID))) &&
                (fallbackText == null || (fallbackText.isNotEmpty() &&
                    fallbackText.codePointCount(0, fallbackText.length) <= MAX_FALLBACK_TEXT_LENGTH)) &&
                (snapshotAttachmentId == null || IDENTIFIER.matches(snapshotAttachmentId)) &&
                (layout == null || layout == LAYOUT_WIDE)

    companion object {
        const val KIND_UI = "ui"
        const val KIND_HTML = "html"
        const val LAYOUT_WIDE = "wide"
        const val MAX_PER_MESSAGE = 40
        const val MAX_TITLE_LENGTH = 120
        const val MAX_FALLBACK_TEXT_LENGTH = 4_000
        /** Prefix of the attachment ids the Mac gives visual snapshots. */
        const val SNAPSHOT_ATTACHMENT_PREFIX = "visual-snapshot_"
        private val IDENTIFIER = Regex("^[A-Za-z0-9._:-]{1,256}$")
    }
}

/**
 * Decodes `visuals` one entry at a time, keeping the first of each id and
 * skipping any entry this version cannot use, so one odd visual never fails
 * its message. Additive keys inside an entry are ignored.
 */
object AidenChatVisualListSerializer : KSerializer<List<AidenChatVisual>> {
    private val delegate = ListSerializer(AidenChatVisual.serializer())
    private val entryJson = Json { ignoreUnknownKeys = true }
    override val descriptor: SerialDescriptor = delegate.descriptor
    override fun serialize(encoder: Encoder, value: List<AidenChatVisual>) = delegate.serialize(encoder, value)
    override fun deserialize(decoder: Decoder): List<AidenChatVisual> {
        val json = decoder as? JsonDecoder ?: return delegate.deserialize(decoder)
        val entries = json.decodeJsonElement() as? JsonArray ?: return emptyList()
        val seen = HashSet<String>()
        return entries.mapNotNull { entry ->
            runCatching { entryJson.decodeFromJsonElement(AidenChatVisual.serializer(), entry) }
                .getOrNull()
                ?.takeIf { it.isWireSafe && seen.add(it.id) }
        }
    }
}

@Serializable
enum class AidenChatSummaryActivity {
    @SerialName("idle") IDLE,
    @SerialName("active") ACTIVE
}

/**
 * List-row state (contract revision 18), in display priority: a chat blocked
 * on the user outranks one that is merely working.
 */
enum class AidenChatRowState(val wire: String, val accessibilityLabel: String) {
    NEEDS_APPROVAL("needs_approval", "Needs approval"),
    NEEDS_INPUT("needs_input", "Needs input"),
    WORKING("working", "Working"),
    IDLE("idle", "Idle");

    companion object {
        fun fromWire(value: String?): AidenChatRowState? = entries.firstOrNull { it.wire == value }
    }
}

@Serializable
data class AidenChatSummary(
    val id: String,
    val workspaceId: String,
    val title: String,
    val titlePending: Boolean,
    @Serializable(with = InstantIso8601Serializer::class) val createdAt: Instant,
    @Serializable(with = InstantIso8601Serializer::class) val updatedAt: Instant,
    val revision: String,
    val activity: AidenChatSummaryActivity,
    /**
     * Raw additive row state. Kept as a string so an older client tolerates a
     * future state instead of rejecting the whole summary page; absent on Macs
     * older than contract revision 18.
     */
    @SerialName("rowState") val rowStateWire: String? = null,
    /** True only when assistant output arrived after the chat was last viewed. */
    val unread: Boolean = false,
    /** Fork lineage (revision 21); rows never carry the summary. */
    val forkedFrom: AidenChatForkLineageRow? = null,
    /**
     * Revision 36: the chat's newest assistant output is a failed turn. The
     * server sends it only when true; older Macs omit it.
     */
    val lastRunFailed: Boolean = false,
    /**
     * Revision 52: the host's Inbox bucket, kept as a string so a newer
     * host's bucket falls back to local placement. Read it through
     * [inboxBucket], which keeps it only together with [inboxSortAtWire].
     */
    @SerialName("inboxBucket")
    @Serializable(with = AidenTolerantStringSerializer::class)
    val inboxBucketWire: String? = null,
    @SerialName("inboxSortAt")
    @Serializable(with = AidenTolerantInstantSerializer::class)
    val inboxSortAtWire: Instant? = null,
    /** Revision 52 Inbox times; each is dropped on its own when malformed. */
    @Serializable(with = AidenTolerantStringSerializer::class) val lastAssistantMessageId: String? = null,
    @Serializable(with = AidenTolerantInstantSerializer::class) val lastAssistantAt: Instant? = null,
    @Serializable(with = AidenTolerantInstantSerializer::class) val attentionSince: Instant? = null,
    @Serializable(with = AidenTolerantInstantSerializer::class) val runStartedAt: Instant? = null,
    /** Revision 52 triage, as `POST /chats/{chatId}/triage` answers it. */
    @Serializable(with = AidenTolerantInstantSerializer::class) val pinnedAt: Instant? = null,
    @Serializable(with = AidenTolerantInstantSerializer::class) val doneAt: Instant? = null,
    @Serializable(with = AidenTolerantInstantSerializer::class) val snoozedUntil: Instant? = null,
    /** The host's triage revision for the chat; null for a chat with none. */
    @Serializable(with = AidenTolerantPositiveIntSerializer::class) val triageRevision: Int? = null
) {
    val rowState: AidenChatRowState? get() = AidenChatRowState.fromWire(rowStateWire)

    /**
     * The host's bucket, only when it arrived with a sort time and names a
     * bucket this build knows. Otherwise the row is placed by local rules.
     */
    val inboxBucket: AidenInboxBucket?
        get() = if (inboxSortAtWire != null) AidenInboxBucket.fromWire(inboxBucketWire) else null

    /** The host's sort time, only alongside a usable [inboxBucket]. */
    val inboxSortAt: Instant? get() = if (inboxBucket != null) inboxSortAtWire else null

    /**
     * Drops the host's bucket after a local change it no longer describes,
     * so the row is placed by the local rules until the host reports again.
     */
    fun withoutHostPlacement(): AidenChatSummary = copy(inboxBucketWire = null, inboxSortAtWire = null)

    /** Keeps [other]'s Inbox times and triage, without its host placement. */
    fun withInboxSignals(other: AidenChatSummary): AidenChatSummary = copy(
        lastAssistantMessageId = other.lastAssistantMessageId,
        lastAssistantAt = other.lastAssistantAt,
        attentionSince = other.attentionSince,
        runStartedAt = other.runStartedAt,
        pinnedAt = other.pinnedAt,
        doneAt = other.doneAt,
        snoozedUntil = other.snoozedUntil,
        triageRevision = other.triageRevision,
        inboxBucketWire = null,
        inboxSortAtWire = null
    )

    /**
     * The row after opening [chat]: a reply the host counts
     * ([AidenChatMessage.isInboxReply]) newer than [lastAssistantAt]
     * moves it (so a Done hold ends, as on the desktop) and drops the host
     * placement that described the row before.
     */
    fun admittingReplies(chat: AidenChat): AidenChatSummary {
        val newest = chat.messages.lastOrNull { it.isInboxReply }
            ?: return this
        if (lastAssistantAt?.let { !newest.createdAt.isAfter(it) } == true) return this
        return copy(lastAssistantAt = newest.createdAt, lastAssistantMessageId = newest.id).withoutHostPlacement()
    }

    /**
     * The row says Failed in place of the unread dot: the unseen output is a
     * failed turn. Viewing the chat clears unread, and with it Failed.
     */
    val showsFailed: Boolean get() = unread && lastRunFailed

    /**
     * The state a list row renders. Local activity is authoritative for
     * idleness (a prompt can only wait while a turn runs); the server supplies
     * the richer attention states. Older Macs fall back to activity alone.
     */
    val displayRowState: AidenChatRowState
        get() {
            if (activity != AidenChatSummaryActivity.ACTIVE) return AidenChatRowState.IDLE
            return when (val state = rowState) {
                AidenChatRowState.NEEDS_APPROVAL, AidenChatRowState.NEEDS_INPUT -> state
                else -> AidenChatRowState.WORKING
            }
        }

    init {
        if (id.isEmpty() || id.length > AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH ||
            workspaceId.isEmpty() || workspaceId.length > AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH ||
            !IDENTIFIER.matches(id) || !IDENTIFIER.matches(workspaceId) ||
            (rowStateWire != null && rowStateWire.length > 64) ||
            revision.isEmpty() || revision.length > AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH ||
            title.codePointCount(0, title.length) > 1_024 ||
            updatedAt.isBefore(createdAt)
        ) {
            throw AidenRemoteContractException.InvalidJson("Invalid Chat Summary model")
        }
    }

    companion object {
        private val IDENTIFIER = Regex("^[A-Za-z0-9._:-]{1,128}$")

        fun fromChat(
            chat: AidenChat,
            activity: AidenChatSummaryActivity = AidenChatSummaryActivity.IDLE
        ): AidenChatSummary = AidenChatSummary(
            id = chat.id,
            workspaceId = chat.workspaceId,
            title = chat.title,
            titlePending = chat.isTitlePending,
            createdAt = chat.createdAt,
            updatedAt = chat.updatedAt,
            revision = chat.revision,
            activity = activity,
            forkedFrom = chat.forkedFrom?.row
        )
    }
}

@Serializable
data class AidenChatSummaryPage(
    val summaries: List<AidenChatSummary>,
    val nextCursor: String? = null
) {
    init {
        val canonicalOrder = summaries.sortedWith(
            compareByDescending<AidenChatSummary> { it.updatedAt }.thenBy { it.id }
        )
        if (summaries.size > AidenRemoteProtocol.MAX_CHAT_SUMMARY_PAGE_SIZE ||
            (nextCursor != null && !AidenRemoteProtocol.CHAT_SUMMARY_CURSOR_PATTERN.matches(nextCursor)) ||
            (nextCursor != null && summaries.isEmpty()) ||
            summaries.map { it.id }.toSet().size != summaries.size ||
            summaries != canonicalOrder
        ) {
            throw AidenRemoteContractException.InvalidJson("Invalid Chat Summary page")
        }
    }

    fun validatedWire(): AidenChatSummaryPage {
        if (summaries.any { !AidenRemoteProtocol.CHAT_SUMMARY_REVISION_PATTERN.matches(it.revision) }) {
            throw AidenRemoteContractException.InvalidJson("Invalid Chat Summary wire revision")
        }
        return this
    }

}

@Serializable
data class AidenChat(
    val id: String,
    var workspaceId: String,
    var botId: String? = null,
    var title: String,
    var providerId: String? = null,
    var modelId: String? = null,
    var messages: List<AidenChatMessage>,
    @Serializable(with = InstantIso8601Serializer::class) val createdAt: Instant,
    @Serializable(with = InstantIso8601Serializer::class) var updatedAt: Instant,
    var revision: String,
    var titlePending: Boolean? = null,
    /** Set when the chat was created by Fork (revision 21). */
    val forkedFrom: AidenChatForkLineage? = null,
    /**
     * Revision 70: the chat's own thinking level, sent only with its model and never on a Bot
     * chat. Older hosts never send it.
     */
    var thinkingLevel: String? = null
) {
    val isBotChat: Boolean get() = botId != null
    val lastViewedMessageId: String? get() = messages.lastOrNull()?.id
    val isTitlePending: Boolean get() = titlePending == true

    init {
        if (id.isEmpty() || id.length > AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH ||
            workspaceId.isEmpty() || workspaceId.length > AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH ||
            (botId != null && (botId!!.isEmpty() || botId!!.length > AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH || !isPathSafe(botId!!))) ||
            revision.isEmpty() || revision.length > AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH ||
            title.length > 1_024 ||
            ((providerId == null) != (modelId == null)) ||
            (providerId != null && (providerId!!.isEmpty() || providerId!!.length > 256)) ||
            (modelId != null && (modelId!!.isEmpty() || modelId!!.length > 512)) ||
            messages.size > 10_000 ||
            !messages.all { it.isWireSafe } ||
            titlePending == false ||
            updatedAt.isBefore(createdAt) ||
            !AidenThinkingLevels.isValidChatLevel(thinkingLevel, modelId, botId)
        ) {
            throw AidenRemoteContractException.InvalidJson("Invalid Chat model")
        }
    }

    private fun isPathSafe(value: String): Boolean =
        value.all { c -> c in '0'..'9' || c in 'A'..'Z' || c in 'a'..'z' || c == '-' || c == '.' || c == ':' || c == '_' }

    companion object {
        fun regularWorkspaceChats(chats: List<AidenChat>): List<AidenChat> = chats.filter { !it.isBotChat }
    }
}

/**
 * One page of `GET /chats/{chatId}/messages` (`chat-messages-window-v1`):
 * messages oldest first, ending just before the requested cursor (or at the
 * newest message), plus whether older visible messages exist. Since contract
 * revision 23 (`chat-messages-window-metadata-v1`) a page also carries the
 * chat metadata a whole-chat read returns, so a refresh from the newest page
 * stays as authoritative for the title and model as `GET /chats/{chatId}`.
 */
@Serializable
data class AidenChatMessagesWindow(
    val chatId: String,
    val revision: String,
    val messages: List<AidenChatMessage>,
    val hasOlder: Boolean,
    val workspaceId: String? = null,
    val botId: String? = null,
    val title: String? = null,
    val titlePending: Boolean? = null,
    val providerId: String? = null,
    val modelId: String? = null,
    @Serializable(with = InstantIso8601Serializer::class) val createdAt: Instant? = null,
    @Serializable(with = InstantIso8601Serializer::class) val updatedAt: Instant? = null,
    /** Fork lineage (revision 21), on a fork's pages as on its whole-chat read. */
    val forkedFrom: AidenChatForkLineage? = null,
    /** Revision 70: the chat's own thinking level, with its model, as on a whole-chat read. */
    val thinkingLevel: String? = null
) {
    init {
        if (chatId.isEmpty() || chatId.length > AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH ||
            revision.isEmpty() || revision.length > AidenRemoteProtocol.MAX_IDENTIFIER_LENGTH ||
            messages.size > MAXIMUM_LIMIT ||
            messages.map { it.id }.toSet().size != messages.size ||
            !messages.all { it.isWireSafe }
        ) {
            throw AidenRemoteContractException.InvalidJson("Invalid messages window")
        }
        // Revision-23 metadata is all-or-nothing and held to the chat
        // projection's rules: a partial set fails closed rather than leaving a
        // refresh to mix the page's title with a stale model.
        val hasAnyMetadata = listOf(workspaceId, botId, title, titlePending, providerId, modelId, createdAt, updatedAt, thinkingLevel)
            .any { it != null }
        if (hasAnyMetadata) chat() ?: throw AidenRemoteContractException.InvalidJson("Invalid messages window metadata")
    }

    /**
     * The chat this page describes, with the page's messages, or null when the
     * page carries no metadata and only a whole-chat read can say it.
     */
    fun chat(): AidenChat? {
        val workspaceId = workspaceId ?: return null
        val title = title ?: return null
        val createdAt = createdAt ?: return null
        val updatedAt = updatedAt ?: return null
        return AidenChat(
            id = chatId,
            workspaceId = workspaceId,
            botId = botId,
            title = title,
            providerId = providerId,
            modelId = modelId,
            messages = messages,
            createdAt = createdAt,
            updatedAt = updatedAt,
            revision = revision,
            titlePending = titlePending,
            forkedFrom = forkedFrom,
            thinkingLevel = thinkingLevel
        )
    }

    companion object {
        const val DEFAULT_LIMIT = 50
        const val MAXIMUM_LIMIT = 200
    }
}

/**
 * Client-side transcript windowing over `chat-messages-window-v1`. The chat
 * screen holds the newest page plus any earlier pages the reader asked for;
 * these rules decide how a fetched page combines with what is on screen.
 */
object AidenTranscriptWindowing {
    const val PAGE_SIZE = AidenChatMessagesWindow.DEFAULT_LIMIT

    data class Presentation(val messages: List<AidenChatMessage>, val hasOlder: Boolean)

    /** Replace the transcript with the newest window, as on open or after a `revision_conflict`. */
    fun latest(window: AidenChatMessagesWindow): Presentation = Presentation(window.messages, window.hasOlder)

    /**
     * Fold a refreshed newest window into the transcript on screen. When the
     * window overlaps it, earlier pages the reader already loaded are kept in
     * front of it; otherwise the window replaces the transcript.
     */
    fun mergingLatest(
        window: AidenChatMessagesWindow,
        current: List<AidenChatMessage>,
        currentHasOlder: Boolean
    ): Presentation {
        val first = window.messages.firstOrNull() ?: return latest(window)
        if (!window.hasOlder) return latest(window)
        val overlap = current.indexOfFirst { it.id == first.id }
        if (overlap <= 0) return latest(window)
        val windowIds = window.messages.mapTo(HashSet()) { it.id }
        val earlier = current.subList(0, overlap).filterNot { windowIds.contains(it.id) }
        return Presentation(earlier + window.messages, currentHasOlder)
    }

    /** Put an earlier page in front of the transcript on screen. */
    fun prepending(page: AidenChatMessagesWindow, current: List<AidenChatMessage>): Presentation {
        val presentIds = current.mapTo(HashSet()) { it.id }
        return Presentation(page.messages.filterNot { presentIds.contains(it.id) } + current, page.hasOlder)
    }

    /** The cursor for the next earlier page: the oldest message the Mac issued. */
    fun earlierCursor(messages: List<AidenChatMessage>): String? =
        messages.firstOrNull { !it.id.startsWith("local-") }?.id
}

@Serializable
enum class AidenChatForkPosition(val wire: String) {
    /** Everything through a settled assistant reply. */
    @SerialName("after") AFTER("after"),
    /** Everything before a user prompt, which comes back as `prefill`. */
    @SerialName("before") BEFORE("before")
}

@Serializable
enum class AidenChatForkSummaryState {
    @SerialName("pending") PENDING,
    @SerialName("ready") READY,
    @SerialName("failed") FAILED
}

/** What happened in the source after the fork point, summarized for the fork. */
@Serializable
data class AidenChatForkSummary(
    val state: AidenChatForkSummaryState,
    val afterMessageId: String,
    /** The focus the summary was asked for. */
    val focus: String? = null,
    val text: String? = null,
    /** A short, safe phrase; provider errors stay on the Mac. */
    val error: String? = null
) {
    init {
        if (afterMessageId.length !in 1..160 || !AFTER_MESSAGE_ID.matches(afterMessageId) ||
            (focus != null && focus.length !in 1..AidenRemoteProtocol.MAX_FORK_SUMMARY_FOCUS_LENGTH) ||
            (text != null && text.length !in 1..32_000) ||
            (error != null && error.length !in 1..1_000)
        ) {
            throw AidenRemoteContractException.InvalidJson("Invalid Chat fork summary")
        }
    }

    /** A pending or failed summary holds new turns until it is ready, retried or skipped. */
    val holdsTurns: Boolean get() = state != AidenChatForkSummaryState.READY

    private companion object {
        val AFTER_MESSAGE_ID = Regex("^[A-Za-z0-9_-]+$")
    }
}

/** The chat and message a fork came from. The source may since have been deleted. */
@Serializable
data class AidenChatForkLineage(
    val chatId: String,
    val messageId: String,
    val position: AidenChatForkPosition,
    @Serializable(with = InstantIso8601Serializer::class) val at: Instant,
    val summary: AidenChatForkSummary? = null
) {
    init {
        if (!AidenChatForkLineageRow.IDENTIFIER.matches(chatId) || !AidenChatForkLineageRow.IDENTIFIER.matches(messageId)) {
            throw AidenRemoteContractException.InvalidJson("Invalid Chat fork lineage")
        }
    }

    val row: AidenChatForkLineageRow
        get() = AidenChatForkLineageRow(chatId = chatId, messageId = messageId, position = position, at = at)
}

/** Fork lineage on a chat summary row, which never carries the summary. */
@Serializable
data class AidenChatForkLineageRow(
    val chatId: String,
    val messageId: String,
    val position: AidenChatForkPosition,
    @Serializable(with = InstantIso8601Serializer::class) val at: Instant
) {
    init {
        if (!IDENTIFIER.matches(chatId) || !IDENTIFIER.matches(messageId)) {
            throw AidenRemoteContractException.InvalidJson("Invalid Chat fork lineage")
        }
    }

    internal companion object {
        val IDENTIFIER = Regex("^[A-Za-z0-9._:-]{1,128}$")
    }
}

/** The prompt an "Edit in fork" returns, with its attachments restaged for this device. */
@Serializable
data class AidenChatForkPrefill(
    val text: String,
    val attachments: List<AidenAttachmentReference> = emptyList()
) {
    init {
        if (text.length > AidenRemoteProtocol.MAX_TEXT_LENGTH || attachments.size > AidenRemoteProtocol.MAX_FORK_PREFILL_ATTACHMENTS) {
            throw AidenRemoteContractException.InvalidJson("Invalid Chat fork prefill")
        }
    }
}

@Serializable
data class AidenChatForkResult(
    val chat: AidenChat,
    val prefill: AidenChatForkPrefill? = null
) {
    init {
        if (chat.forkedFrom == null) {
            throw AidenRemoteContractException.InvalidJson("Fork result chat has no lineage")
        }
    }
}

@Serializable
data class AidenChatForkSummaryCancel(val cancelled: Boolean)

@Serializable
data class AidenModel(
    val id: String,
    val label: String,
    val supportsImages: Boolean? = null,
    val thinkingLevels: List<String>? = null,
    val defaultThinkingLevel: String? = null,
    val thinkingCanDisable: Boolean? = null,
    val hidden: Boolean? = null
) {
    val isHidden: Boolean get() = hidden == true
    val acceptsImageInput: Boolean get() = supportsImages != false

    val effectiveThinkingLevel: String?
        get() {
            if (thinkingLevels.isNullOrEmpty()) return null
            if (defaultThinkingLevel != null && thinkingLevels.contains(defaultThinkingLevel)) return defaultThinkingLevel
            if (thinkingLevels.contains("medium")) return "medium"
            if (thinkingLevels.contains("high")) return "high"
            if (thinkingLevels.contains("low")) return "low"
            if (thinkingLevels.contains("off")) return "off"
            return thinkingLevels.firstOrNull()
        }

    fun thinkingLabel(level: String): String {
        return if (level == "off" && thinkingCanDisable == false) "Hide" else level.replaceFirstChar { it.uppercase() }
    }
}

@Serializable
data class AidenProviderArtwork(
    val mimeType: String,
    val dataBase64: String
) {
    val boundedPNGData: ByteArray?
        get() {
            if (mimeType != "image/png" || dataBase64.length > 44_000) return null
            val bytes = try { Base64.getDecoder().decode(dataBase64) } catch (_: Exception) { return null }
            if (bytes.size > 32 * 1024 || bytes.size < 24) return null
            val pngHeader = byteArrayOf(137.toByte(), 80, 78, 71, 13, 10, 26, 10)
            for (i in 0..7) if (bytes[i] != pngHeader[i]) return null
            val ihdr = byteArrayOf(73, 72, 68, 82)
            for (i in 0..3) if (bytes[12 + i] != ihdr[i]) return null
            fun dimension(offset: Int): Long {
                return ((bytes[offset].toLong() and 0xFF) shl 24) or
                        ((bytes[offset + 1].toLong() and 0xFF) shl 16) or
                        ((bytes[offset + 2].toLong() and 0xFF) shl 8) or
                        (bytes[offset + 3].toLong() and 0xFF)
            }
            val width = dimension(16)
            val height = dimension(20)
            if (width <= 0 || height <= 0 || width > 64 || height > 64) return null
            return bytes
        }
}

@Serializable
data class AidenProvider(
    val id: String,
    val label: String,
    val artwork: AidenProviderArtwork? = null,
    val models: List<AidenModel>
) {
    val visibleModels: List<AidenModel> get() = models.filter { !it.isHidden }
}

@Serializable
data class AidenModelCatalog(
    val providers: List<AidenProvider>,
    val defaults: Map<String, String> = emptyMap(),
    /**
     * Revision 70: the host's Agent Slider. Null from an older host, a host without a readable
     * slider, or a slider that breaks the contract; the phone then offers only the model list.
     */
    @Serializable(with = AidenAgentSliderTolerantSerializer::class)
    val agentSlider: AidenAgentSlider? = null
) {
    val visibleProviders: List<AidenProvider>
        get() = providers.mapNotNull { p ->
            val v = p.visibleModels
            if (v.isEmpty()) null else p.copy(models = v)
        }
}

/** The generation thinking levels (`GENERATION_THINKING_LEVELS` in `renderer/shared/generation-thinking.ts`). */
object AidenThinkingLevels {
    val ALL: List<String> = listOf("off", "low", "medium", "high", "xhigh", "max")

    /**
     * Revision 70: a chat's own level needs its model and is regular-chat-only. Its value is only
     * bounded, so a level a later host adds never costs the phone the whole chat.
     */
    internal fun isValidChatLevel(level: String?, modelId: String?, botId: String?): Boolean =
        level == null || (modelId != null && botId == null && level.isNotEmpty() && level.length <= 32)
}

/**
 * Revision 70: why an Agent Slider stop can or cannot run from this phone. [UNKNOWN] stands for a
 * value a later host adds, or a stop whose level this phone doesn't know: that stop can't be
 * chosen, and the rest of the slider stays.
 */
enum class AidenAgentSliderAvailability(val rawValue: String?) {
    READY("ready"),
    UNASSIGNED("unassigned"),
    PROVIDER_MISSING("provider-missing"),
    NOT_SIGNED_IN("not-signed-in"),
    MODEL_MISSING("model-missing"),
    HIDDEN("hidden"),
    /** The stop runs on the computer only, such as an agent harness or a model phones aren't sent. */
    COMPUTER_ONLY("computer-only"),
    UNKNOWN(null);

    companion object {
        fun fromRaw(raw: String): AidenAgentSliderAvailability =
            entries.firstOrNull { it.rawValue == raw } ?: UNKNOWN
    }
}

/**
 * Revision 70: one stop of `GET /models` `agentSlider`. A stop names its provider and model, both
 * or neither, exactly when it is ready, and a level only then. [thinkingLevel] is the level a turn
 * on this stop runs with on the host, already fitted to the model. [providerLabel] and
 * [modelLabel] are display names only, never ids.
 */
@Serializable(with = AidenAgentSliderStopSerializer::class)
data class AidenAgentSliderStop(
    val id: String,
    val label: String,
    val providerId: String? = null,
    val modelId: String? = null,
    val thinkingLevel: String? = null,
    val availability: AidenAgentSliderAvailability,
    val providerLabel: String? = null,
    val modelLabel: String? = null
) {
    init {
        val labelCodePoints = label.codePointCount(0, label.length)
        val hasIds = providerId != null
        if (!STOP_ID.matches(id) ||
            label.trim() != label || labelCodePoints !in 1..LABEL_MAX || hasControl(label) ||
            hasIds != (modelId != null) ||
            (providerId != null && (providerId.isEmpty() || providerId.length > 256)) ||
            (modelId != null && (modelId.isEmpty() || modelId.length > 512)) ||
            (availability != AidenAgentSliderAvailability.UNKNOWN && hasIds != (availability == AidenAgentSliderAvailability.READY)) ||
            (thinkingLevel != null && (availability != AidenAgentSliderAvailability.READY || thinkingLevel !in AidenThinkingLevels.ALL)) ||
            !isDisplayName(providerLabel) || !isDisplayName(modelLabel)
        ) {
            throw AidenRemoteContractException.InvalidJson("Invalid Agent Slider stop")
        }
    }

    val isReady: Boolean get() = availability == AidenAgentSliderAvailability.READY

    /** What a turn sent from this stop names: exactly its provider, model and level. Null unless ready. */
    val turnSelection: AidenChatModelSelection?
        get() = if (isReady) AidenChatModelSelection(providerId, modelId, thinkingLevel) else null

    companion object {
        private val STOP_ID = Regex("^[A-Za-z0-9_-]{1,64}$")
        private const val LABEL_MAX = 24
        private const val DISPLAY_NAME_MAX = 256

        private fun hasControl(text: String): Boolean =
            text.codePoints().anyMatch { Character.getType(it) == Character.CONTROL.toInt() }

        private fun isDisplayName(text: String?): Boolean =
            text == null || (text.isNotEmpty() && text.codePointCount(0, text.length) <= DISPLAY_NAME_MAX)
    }
}

/** The stop as the host spells it, before an unknown availability or level is read as [AidenAgentSliderAvailability.UNKNOWN]. */
@Serializable
private data class AidenAgentSliderStopWire(
    val id: String,
    val label: String,
    val providerId: String? = null,
    val modelId: String? = null,
    val thinkingLevel: String? = null,
    val availability: String,
    val providerLabel: String? = null,
    val modelLabel: String? = null
)

/**
 * Reads a stop tolerantly: an availability this phone doesn't know, or a level it doesn't know,
 * leaves the stop's id and label but makes it [AidenAgentSliderAvailability.UNKNOWN] with no level,
 * so it can't be chosen and the rest of the slider stays.
 */
object AidenAgentSliderStopSerializer : KSerializer<AidenAgentSliderStop> {
    override val descriptor: SerialDescriptor = AidenAgentSliderStopWire.serializer().descriptor

    override fun deserialize(decoder: Decoder): AidenAgentSliderStop {
        val wire = decoder.decodeSerializableValue(AidenAgentSliderStopWire.serializer())
        val known = AidenAgentSliderAvailability.fromRaw(wire.availability)
        val levelKnown = wire.thinkingLevel == null || wire.thinkingLevel in AidenThinkingLevels.ALL
        val availability = if (levelKnown) known else AidenAgentSliderAvailability.UNKNOWN
        return AidenAgentSliderStop(
            id = wire.id,
            label = wire.label,
            providerId = wire.providerId,
            modelId = wire.modelId,
            thinkingLevel = wire.thinkingLevel.takeIf { availability == AidenAgentSliderAvailability.READY },
            availability = availability,
            providerLabel = wire.providerLabel,
            modelLabel = wire.modelLabel
        )
    }

    override fun serialize(encoder: Encoder, value: AidenAgentSliderStop) {
        val raw = value.availability.rawValue
            ?: throw SerializationException("An Agent Slider stop of unknown availability is never sent")
        encoder.encodeSerializableValue(
            AidenAgentSliderStopWire.serializer(),
            AidenAgentSliderStopWire(
                value.id, value.label, value.providerId, value.modelId, value.thinkingLevel, raw,
                value.providerLabel, value.modelLabel
            )
        )
    }
}

/** Revision 70: the host's Agent Slider, 3 to 7 stops left to right, and the Reset to home stop. */
@Serializable
data class AidenAgentSlider(
    val stops: List<AidenAgentSliderStop>,
    val homeStopId: String
) {
    init {
        if (stops.size !in MIN_STOPS..MAX_STOPS ||
            stops.map { it.id }.toSet().size != stops.size ||
            stops.none { it.id == homeStopId }
        ) {
            throw AidenRemoteContractException.InvalidJson("Invalid Agent Slider")
        }
    }

    val homeStop: AidenAgentSliderStop get() = stops.first { it.id == homeStopId }

    companion object {
        const val MIN_STOPS = 3
        const val MAX_STOPS = 7
    }
}

/**
 * Reads `agentSlider` without letting it cost the phone its model list: a slider that breaks the
 * contract reads as null, as if the host had none.
 */
object AidenAgentSliderTolerantSerializer : KSerializer<AidenAgentSlider?> {
    override val descriptor: SerialDescriptor = JsonElement.serializer().descriptor.nullable

    override fun deserialize(decoder: Decoder): AidenAgentSlider? {
        val json = decoder as? JsonDecoder ?: return decoder.decodeSerializableValue(AidenAgentSlider.serializer())
        val element = json.decodeJsonElement()
        return try {
            json.json.decodeFromJsonElement(AidenAgentSlider.serializer(), element)
        } catch (_: SerializationException) {
            null
        } catch (_: IllegalArgumentException) {
            null
        } catch (_: AidenRemoteContractException) {
            null
        }
    }

    @OptIn(kotlinx.serialization.ExperimentalSerializationApi::class)
    override fun serialize(encoder: Encoder, value: AidenAgentSlider?) {
        if (value == null) encoder.encodeNull() else encoder.encodeSerializableValue(AidenAgentSlider.serializer(), value)
    }
}

@Serializable
data class AidenTurnStart(
    val text: String,
    val providerId: String? = null,
    val modelId: String? = null,
    val thinkingLevel: String? = null,
    val attachmentIds: List<String>? = null,
    val skill: AidenSkillInvocation? = null,
    /** Revision 70: true only when the Mac should keep this provider, model and level as the chat's own. */
    val saveSelection: Boolean? = null
)

@Serializable
data class AidenTurnStartResponse(
    val turnId: String,
    val streamId: String,
    val status: String,
    val message: AidenChatMessage
)

@Serializable
enum class AidenStreamState {
    @SerialName("queued") QUEUED,
    @SerialName("running") RUNNING,
    @SerialName("waiting_for_approval") WAITING_FOR_APPROVAL,
    @SerialName("reconciling") RECONCILING,
    @SerialName("done") DONE,
    @SerialName("error") ERROR,
    @SerialName("cancelled") CANCELLED,
    @SerialName("interrupted") INTERRUPTED;

    val isTerminal: Boolean
        get() = this == DONE || this == ERROR || this == CANCELLED || this == INTERRUPTED
}

@Serializable
data class AidenStreamStatus(
    val streamId: String,
    val chatId: String,
    val turnId: String,
    val state: AidenStreamState,
    val lastSequence: Int,
    @Serializable(with = InstantIso8601Serializer::class) val updatedAt: Instant
)

@Serializable
data class AidenStreamPendingApproval(
    val approvalId: String,
    val streamId: String,
    val chatId: String,
    val summary: String,
    val toolCallId: String,
    val toolName: String,
    @Serializable(with = InstantIso8601Serializer::class) val expiresAt: Instant,
    val canAllow: Boolean,
    /** Contract revision 17. Raw names so an unknown future scope never fails
     * decoding; [AidenApprovalScope.offered] keeps the known ones. */
    val scopes: List<String>? = null,
    /** Contract revision 39 (`schedule:cards`): a scheduled-task card. An invalid one reads as null. */
    @Serializable(with = AidenApprovalScheduleLenientSerializer::class)
    val schedule: AidenApprovalSchedule? = null,
    /**
     * Contract revision 61 (`approval:cards`): the typed card the desktop shows. It must agree
     * with [canAllow] and every offered scope, or the approval is refused.
     */
    @Serializable(with = AidenApprovalCardSerializer::class)
    val card: AidenApprovalCard? = null
) {
    init {
        card?.let { AidenApprovalCard.requireAgrees(it, canAllow, scopes) }
    }
}

@Serializable
data class AidenStreamApprovalSnapshot(
    val approval: AidenStreamPendingApproval? = null
)

@Serializable
enum class AidenStreamInputMode {
    @SerialName("steer") STEER,
    @SerialName("queue") QUEUE
}

@Serializable
data class AidenStreamInputRequest(
    val mode: AidenStreamInputMode,
    val text: String
)

@Serializable
enum class AidenStreamInputStatus {
    @SerialName("admitted") ADMITTED,
    @SerialName("rejected") REJECTED
}

@Serializable
enum class AidenStreamInputQueue {
    @SerialName("steer") STEER,
    @SerialName("follow-up") FOLLOW_UP
}

@Serializable
enum class AidenStreamInputRejectionReason {
    @SerialName("run_not_active") RUN_NOT_ACTIVE,
    @SerialName("cancelled") CANCELLED,
    @SerialName("capacity") CAPACITY,
    @SerialName("invalid") INVALID
}

@Serializable
data class AidenStreamInputResult(
    val streamId: String,
    val chatId: String,
    val turnId: String,
    val mode: AidenStreamInputMode,
    val status: AidenStreamInputStatus,
    val queue: AidenStreamInputQueue? = null,
    val reason: AidenStreamInputRejectionReason? = null,
    val committed: Boolean,
    val messageId: String? = null
)

/**
 * Remote Slice 2 busy-composer presentation rules (iOS parity:
 * AidenRunInputPresentation). The Queue/Steer control is shown while the
 * displayed stream is controllable and the server negotiated
 * `chat-run-input-v1`; it only submits when the composer also holds text.
 * Drafts are consumed only when the Mac durably committed the message; every
 * other outcome keeps the draft untouched so a busy→idle race can never
 * become an implicit Send.
 */
object AidenRunInputPresentation {
    data class Attempt(
        val key: UUID,
        val streamId: String,
        val mode: AidenStreamInputMode,
        val text: String
    )

    /** The mode the busy composer starts in, and returns to once a run ends. */
    val defaultMode: AidenStreamInputMode = AidenStreamInputMode.QUEUE

    /** Whether the busy composer shows the Queue/Steer control. It stays
     * visible (dimmed) with an empty draft so a mode can be picked before
     * typing. */
    fun offersRunInput(
        isStreaming: Boolean,
        canControl: Boolean,
        supports: Boolean
    ): Boolean = isStreaming && canControl && supports

    /** Whether the offered control can submit right now. */
    fun canSubmitRunInput(
        offered: Boolean,
        hasDraft: Boolean,
        isSubmitting: Boolean,
        isStopping: Boolean
    ): Boolean = offered && hasDraft && !isSubmitting && !isStopping

    /** The chosen mode is sticky for the life of a run and resets to
     * [defaultMode] once the run is no longer streaming. */
    fun stickyMode(current: AidenStreamInputMode, isStreaming: Boolean): AidenStreamInputMode =
        if (isStreaming) current else defaultMode

    fun consumesDraft(result: AidenStreamInputResult): Boolean =
        result.status == AidenStreamInputStatus.ADMITTED || result.committed

    fun consumedDraft(submitted: String, current: String): String {
        // Char.isWhitespace covers Unicode space separators, matching iOS
        // CharacterSet.whitespacesAndNewlines semantics.
        if (current.trim { it.isWhitespace() } == submitted) return ""
        if (current.startsWith(submitted)) {
            return current.drop(submitted.length).trim { it.isWhitespace() }
        }
        return current
    }

    fun receipt(result: AidenStreamInputResult): String? = when (result.status) {
        AidenStreamInputStatus.ADMITTED -> when (result.queue) {
            AidenStreamInputQueue.STEER -> "Steering the current run"
            AidenStreamInputQueue.FOLLOW_UP, null -> "Queued to run next"
        }
        AidenStreamInputStatus.REJECTED -> {
            if (!result.committed) null else when (result.reason) {
                AidenStreamInputRejectionReason.CANCELLED ->
                    "Saved to the chat — the run was cancelled before it could use it"
                AidenStreamInputRejectionReason.CAPACITY ->
                    "Saved to the chat — the run queue was full"
                // A hook refused it, so it's kept in the chat but never queued.
                AidenStreamInputRejectionReason.INVALID ->
                    "Saved to the chat — it wasn't sent to the run"
                AidenStreamInputRejectionReason.RUN_NOT_ACTIVE, null ->
                    "Saved to the chat — the run ended before it could use it"
            }
        }
    }

    fun rejectionMessage(reason: AidenStreamInputRejectionReason?): String = when (reason) {
        AidenStreamInputRejectionReason.RUN_NOT_ACTIVE ->
            "The run already finished. Your draft is unchanged."
        AidenStreamInputRejectionReason.CANCELLED ->
            "The run was cancelled. Your draft is unchanged."
        AidenStreamInputRejectionReason.CAPACITY ->
            "The follow-up queue is full. Your draft is unchanged — try again in a moment."
        AidenStreamInputRejectionReason.INVALID, null ->
            "That input was not accepted. Your draft is unchanged."
    }

    /** A manual retry of the exact same submission replays the Mac's original
     * outcome instead of risking a duplicate committed message. */
    fun reusesIdempotencyKey(
        last: Attempt?,
        streamId: String,
        mode: AidenStreamInputMode,
        text: String
    ): Boolean = last != null && last.streamId == streamId && last.mode == mode && last.text == text
}

@Serializable
enum class AidenApprovalDecision {
    @SerialName("allow") ALLOW,
    @SerialName("deny") DENY
}

/** Contract revision 17 allow scopes. ONCE authorizes one call; CHAT and
 * ALWAYS let the Mac remember the exact same tool and target for this chat or,
 * until revoked in desktop Settings, for the workspace. */
@Serializable
enum class AidenApprovalScope(val wireName: String) {
    @SerialName("once") ONCE("once"),
    @SerialName("chat") CHAT("chat"),
    @SerialName("always") ALWAYS("always");

    companion object {
        /** Known offered scopes in canonical order; anything not broader than
         * a one-time allow collapses to `[ONCE]`. */
        fun offered(raw: List<String>?): List<AidenApprovalScope> {
            val known = raw.orEmpty().toSet()
            val broader = entries.filter { it != ONCE && known.contains(it.wireName) }
            return if (broader.isEmpty()) listOf(ONCE) else listOf(ONCE) + broader
        }
    }
}

/** POST /approvals/{id}/respond body. `scope` is dropped for a one-time allow
 * or any deny so pre-revision-17 hosts see the original body shape. */
@Serializable
data class AidenApprovalRequest(
    val decision: AidenApprovalDecision,
    val scope: AidenApprovalScope? = null
) {
    companion object {
        fun of(decision: AidenApprovalDecision, scope: AidenApprovalScope?): AidenApprovalRequest =
            AidenApprovalRequest(
                decision = decision,
                scope = scope?.takeIf { decision == AidenApprovalDecision.ALLOW && it != AidenApprovalScope.ONCE }
            )
    }
}

@Serializable
data class AidenApprovalResponse(
    val approvalId: String,
    val decision: AidenApprovalDecision,
    val scope: AidenApprovalScope? = null,
    @Serializable(with = InstantIso8601Serializer::class) val resolvedAt: Instant
)

data class AidenPendingApproval(
    val id: String,
    val summary: String,
    val toolName: String,
    val expiresAt: Instant,
    val canRespond: Boolean,
    val hasRequiredWriteCapability: Boolean,
    val hostCanAllow: Boolean,
    val canAllow: Boolean,
    val scopes: List<AidenApprovalScope> = listOf(AidenApprovalScope.ONCE),
    /**
     * Revision 39: the scheduled-task card, kept only on a `schedule_task` approval. Display
     * only: it never changes [canAllow] or [scopes]. Approvals are never persisted, so a
     * relaunch reads it again from the host.
     */
    val schedule: AidenApprovalSchedule? = null,
    /**
     * Revision 61 (`approval:cards`): the typed card. When present it replaces the summary
     * card, and its buttons are the only answers offered: each sends exactly its decision and
     * scope.
     */
    val card: AidenApprovalCard? = null
)

data class AidenApprovalCapabilities(
    val canRespond: Boolean,
    val canWriteSchedules: Boolean
) {
    companion object {
        val UNRESTRICTED = AidenApprovalCapabilities(canRespond = true, canWriteSchedules = true)
    }
}

object AidenApprovalPresentation {
    private val automationTools = setOf("schedule_task", "edit_automation")

    /**
     * Host summary prefixes that name the tool, which the card's title already says.
     * Desktop hosts write the first four; the CLI daemon writes the last three.
     */
    private val actionPrefixes = mapOf(
        "run_command" to "Run command: ",
        "edit_file" to "Edit file: ",
        "write_file" to "Create or replace file: ",
        "share_image" to "Share image in chat: ",
        "bash" to "Run command: ",
        "read" to "Read file: ",
        "ls" to "List folder: "
    )

    fun isAutomation(toolName: String): Boolean = automationTools.contains(toolName)

    fun title(toolName: String): String = when (toolName) {
        "schedule_task" -> "Save this scheduled task?"
        "edit_automation" -> "Change this automation?"
        else -> "Approval needed"
    }

    /** The exact action the host asks about, without a prefix the title repeats. */
    fun requestedAction(toolName: String, summary: String): String {
        val trimmed = summary.trim()
        val prefix = actionPrefixes[toolName]
        if (prefix != null && trimmed.startsWith(prefix)) {
            val rest = trimmed.removePrefix(prefix).trim()
            if (rest.isNotEmpty()) return rest
        }
        return trimmed.ifEmpty { "Review requested action" }
    }

    /** The card's title: the requested action as a plain question. Matches desktop and iOS. */
    fun headline(toolName: String, summary: String): String = when (toolName) {
        "run_command", "bash" -> "Run this command?"
        "edit_file", "edit" -> fileName(toolName, summary)?.let { "Edit $it?" } ?: "Edit files?"
        "write_file", "write" -> fileName(toolName, summary)?.let { "Write $it?" } ?: "Write a file?"
        "delete_file" -> "Delete files?"
        "move_file" -> "Move files?"
        "read_file", "read" -> "Read a file?"
        "ls" -> "List a folder?"
        "grep", "find" -> "Search files?"
        "web_fetch" -> "Open a web page?"
        "generate_image" -> "Generate an image?"
        "share_image" -> "Share this image in the chat?"
        else -> title(toolName)
    }

    /** A short file name for the title, only when the host summary names one path. */
    private fun fileName(toolName: String, summary: String): String? {
        val prefix = actionPrefixes[toolName] ?: return null
        if (!summary.trim().startsWith(prefix)) return null
        val path = requestedAction(toolName, summary)
        if (path.any { it == '\n' || it == '\r' }) return null
        val name = path.substringAfterLast('/')
        return name.takeIf { it.isNotEmpty() && it.length <= 60 }
    }

    fun scopeTitle(scope: AidenApprovalScope): String = when (scope) {
        AidenApprovalScope.ONCE -> "Allow once"
        AidenApprovalScope.CHAT -> "Allow for this chat"
        AidenApprovalScope.ALWAYS -> "Always allow"
    }

    /**
     * What a remembered scope covers, under its menu title. A command rule matches only
     * that exact command, but a file rule matches the tool and path, so it also covers
     * later changes with different contents.
     */
    fun scopeDetail(scope: AidenApprovalScope, toolName: String): String? {
        if (scope == AidenApprovalScope.ONCE) return null
        val target = when (toolName) {
            "run_command" -> "This exact command"
            "edit_file" -> "Any edit to this file"
            "write_file" -> "Any write to this file"
            else -> "This exact action"
        }
        return if (scope == AidenApprovalScope.CHAT) "$target, until Aiden quits" else "$target in this workspace"
    }

    fun requiresDesktopConfirmation(approval: AidenPendingApproval): Boolean =
        isAutomation(approval.toolName) && approval.canRespond &&
                approval.hasRequiredWriteCapability && !approval.hostCanAllow
}

object AidenPendingApprovalResolution {
    fun resolve(
        approval: AidenStreamPendingApproval?,
        streamId: String,
        chatId: String,
        capabilities: AidenApprovalCapabilities = AidenApprovalCapabilities.UNRESTRICTED,
        now: Instant = Instant.now()
    ): AidenPendingApproval? {
        if (approval == null || approval.streamId != streamId || approval.chatId != chatId || !approval.expiresAt.isAfter(now)) {
            return null
        }
        val hasRequiredWriteCapability =
            !AidenApprovalPresentation.isAutomation(approval.toolName) || capabilities.canWriteSchedules
        val canAllow = approval.canAllow && capabilities.canRespond && hasRequiredWriteCapability
        return AidenPendingApproval(
            id = approval.approvalId,
            summary = approval.summary,
            toolName = approval.toolName,
            expiresAt = approval.expiresAt,
            canRespond = capabilities.canRespond,
            hasRequiredWriteCapability = hasRequiredWriteCapability,
            hostCanAllow = approval.canAllow,
            canAllow = canAllow,
            scopes = if (canAllow && !AidenApprovalPresentation.isAutomation(approval.toolName)) {
                AidenApprovalScope.offered(approval.scopes)
            } else {
                listOf(AidenApprovalScope.ONCE)
            },
            schedule = AidenApprovalSchedule.forTool(approval.toolName, approval.schedule),
            // Deny stays answerable; only the allows go, saying why.
            card = approval.card?.let {
                when {
                    canAllow -> it
                    capabilities.canRespond && !hasRequiredWriteCapability -> it.denyOnly(AidenApprovalCard.SCHEDULE_WRITE_REQUIRED)
                    else -> it.denyOnly()
                }
            }
        )
    }
}

data class AidenLiveTool(
    val id: String,
    val name: String,
    var status: String? = null
)

@Serializable
data class AidenUsageTokens(
    val input: Int,
    val output: Int,
    val cacheRead: Int,
    val cacheWrite: Int,
    val cacheWrite1h: Int? = null,
    val reasoning: Int,
    val total: Int
)

@Serializable
data class AidenUsageTotals(
    val requests: Int,
    val completedRequests: Int,
    val failedRequests: Int,
    val cancelledRequests: Int,
    val reportedTokenRequests: Int,
    val unmeteredRequests: Int,
    val localRequests: Int,
    val costedRequests: Int,
    val unpricedHostedRequests: Int,
    val hostedCostUsd: Double,
    val activeDays: Int,
    val currentStreak: Int,
    val longestStreak: Int,
    val tokens: AidenUsageTokens
) {
    val hostedCostSummary: String get() {
        if (unpricedHostedRequests > 0 && costedRequests == 0) return "Cost unavailable"
        val tracked = java.text.NumberFormat.getCurrencyInstance().apply { currency = java.util.Currency.getInstance("USD") }.format(hostedCostUsd)
        return if (unpricedHostedRequests > 0) "$tracked tracked; $unpricedHostedRequests requests unpriced" else tracked
    }
}

@Serializable
data class AidenUsageDay(
    val date: String,
    val requests: Int,
    val reportedTokenRequests: Int,
    val unmeteredRequests: Int,
    val tokens: AidenUsageTokens,
    val hostedCostUsd: Double
)

@Serializable
data class AidenUsageModel(
    val providerId: String,
    val providerLabel: String,
    val modelId: String,
    val modelLabel: String,
    val local: Boolean,
    val requests: Int,
    val reportedTokenRequests: Int,
    val unmeteredRequests: Int,
    val tokens: AidenUsageTokens,
    val hostedCostUsd: Double
) {
    val id: String get() = "$providerId:$modelId:$local"
}

@Serializable
data class AidenUsageSummary(
    val range: String,
    val startDate: String,
    val endDate: String,
    val totals: AidenUsageTotals,
    val days: List<AidenUsageDay>,
    val models: List<AidenUsageModel>
)

@Serializable
data class AidenAttachmentReference(
    val id: String,
    val name: String,
    val mimeType: String,
    val kind: AidenAttachmentKind,
    val size: Int,
    @Serializable(with = InstantIso8601Serializer::class) val expiresAt: Instant
) {
    fun isValid(now: Instant = Instant.now()): Boolean {
        if (!id.matches(Regex("^att_[A-Za-z0-9_-]{43}$")) || !expiresAt.isAfter(now) || size !in 0..8 * 1_048_576 ||
            name.isEmpty() || name.length > 255 || name.any { it.code <= 0x1f || it.code == 0x7f || it == '/' || it == '\\' } ||
            mimeType.isEmpty() || mimeType.length > 120
        ) return false

        return when (kind) {
            AidenAttachmentKind.IMAGE -> mimeType == "image/jpeg" || mimeType == "image/png"
            AidenAttachmentKind.TEXT -> size <= 400_000 && ALLOWED_TEXT_MIME_TYPES.contains(mimeType)
        }
    }

    companion object {
        val ALLOWED_TEXT_MIME_TYPES = setOf(
            "text/plain", "text/markdown", "text/csv", "application/json", "application/xml",
            "application/yaml", "application/x-yaml", "application/javascript", "application/typescript"
        )
    }
}

data class AidenBotReplyProjection(
    val finalText: String,
    val progressText: String
) {
    companion object {
        fun resolve(
            text: String,
            timeline: AidenGenerationTimeline?,
            isActive: Boolean
        ): AidenBotReplyProjection {
            val cleanedText = text.trim()
            if (cleanedText.isEmpty()) {
                return AidenBotReplyProjection(finalText = "", progressText = "")
            }
            val toolSteps = timeline?.steps?.filter { it.kind == AidenAgentStep.Kind.TOOL } ?: emptyList()
            val maxContentOffset = toolSteps.mapNotNull { it.contentOffset }.maxOrNull()
            if (isActive || timeline == null || maxContentOffset == null) {
                return if (isActive) {
                    AidenBotReplyProjection(finalText = "", progressText = deduplicatedProgress(text))
                } else {
                    AidenBotReplyProjection(finalText = cleanedText, progressText = "")
                }
            }
            val boundary = minOf(maxContentOffset, text.length)
            val progress = text.substring(0, boundary)
            val final = text.substring(boundary)
            return AidenBotReplyProjection(
                finalText = final.trim(),
                progressText = deduplicatedProgress(progress)
            )
        }

        private fun deduplicatedProgress(text: String): String {
            val seen = mutableSetOf<String>()
            val paragraphs = text.split("\n\n")
            val result = mutableListOf<String>()
            for (paragraph in paragraphs) {
                val cleaned = paragraph.trim()
                if (cleaned.isEmpty()) continue
                val identity = cleaned.split(AidenChatPatterns.WHITESPACE).filter { it.isNotEmpty() }.joinToString(" ")
                if (seen.add(identity)) {
                    result.add(cleaned)
                }
            }
            return result.joinToString("\n\n")
        }
    }
}

object AidenChatTitleReconciliation {
    val retryMilliseconds = listOf(400L, 800L, 1200L, 2000L, 3000L, 3500L, 3500L)
}

class AidenTerminalReplayGate {
    var hasReplayedTerminalCursor = false
        private set

    fun shouldReplay(state: AidenStreamState): Boolean {
        if (state.isTerminal && !hasReplayedTerminalCursor) {
            hasReplayedTerminalCursor = true
            return true
        }
        return false
    }
}

object AidenTerminalReconciliation {
    /**
     * Exponential backoff (1 s doubling to a 30 s cap) with equal jitter: the
     * delay falls in the upper half of the step, so many devices that lost the
     * same Mac at once do not reconnect in lockstep.
     */
    fun retryDelayMilliseconds(attempt: Int, random: kotlin.random.Random = kotlin.random.Random.Default): Long {
        val safeAttempt = maxOf(0, minOf(attempt, 5))
        val ceiling = minOf(30_000L, 1_000L * (1L shl safeAttempt))
        val floor = ceiling / 2
        return floor + random.nextLong(ceiling - floor + 1)
    }

    fun isDefinitiveMissingStream(error: Throwable): Boolean {
        if (error is AidenRemoteContractException) {
            return false
        }
        return false
    }
}

data class AidenAttachmentContent(
    val data: ByteArray,
    val mimeType: String
)

enum class AidenMissingStreamResolutionState {
    CANCELLED,
    FAILED,
    COMPLETE,
    INTERRUPTED
}

object AidenMissingStreamResolution {
    fun resolve(messages: List<AidenChatMessage>): AidenMissingStreamResolutionState {
        val last = messages.lastOrNull() ?: return AidenMissingStreamResolutionState.INTERRUPTED
        if (last.role == AidenChatRole.USER) {
            return AidenMissingStreamResolutionState.INTERRUPTED
        }
        val outcome = last.outcome
        if (outcome != null) {
            return when (outcome.status) {
                AidenMessageOutcomeStatus.CANCELLED -> AidenMissingStreamResolutionState.CANCELLED
                AidenMessageOutcomeStatus.FAILED -> AidenMissingStreamResolutionState.FAILED
            }
        }
        return AidenMissingStreamResolutionState.COMPLETE
    }
}

class AidenTurnAttemptTracker {
    private var pendingRequest: AidenTurnStart? = null
    private var pendingKey: UUID? = null

    @Synchronized
    fun key(request: AidenTurnStart): UUID {
        if (pendingRequest == request && pendingKey != null) {
            return pendingKey!!
        }
        val key = UUID.randomUUID()
        pendingRequest = request
        pendingKey = key
        return key
    }

    @Synchronized
    fun reset() {
        pendingRequest = null
        pendingKey = null
    }
}

object AidenTurnRequestBuilder {
    fun make(
        text: String,
        providerId: String?,
        modelId: String?,
        thinkingLevel: String?,
        attachments: List<AidenAttachmentReference>,
        skill: AidenRemoteSkillCatalogEntry? = null,
        saveSelection: Boolean = false
    ): AidenTurnStart {
        return AidenTurnStart(
            text = text,
            providerId = providerId,
            modelId = modelId,
            thinkingLevel = thinkingLevel,
            attachmentIds = if (attachments.isEmpty()) null else attachments.map { it.id },
            skill = skill?.takeIf { it.available }?.let { AidenSkillInvocation(it) },
            saveSelection = if (saveSelection && providerId != null && modelId != null) true else null
        )
    }
}

object AidenDraftSendReconciliation {
    /**
     * A turn the Mac refused without running it: the phone drops the saved attempt and shows the
     * Mac's reason. A 409 is settled only for `workspace_unavailable` (a moved or deleted folder),
     * which the Mac sends before anything runs; other conflicts may have an unknown outcome.
     */
    fun refusalSettlesSend(statusCode: Int, code: AidenRemoteErrorCode): Boolean =
        statusCode in setOf(400, 401, 403, 404, 413, 422, 429) ||
            (statusCode == 409 && code == AidenRemoteErrorCode.WORKSPACE_UNAVAILABLE)

    fun failedDraft(submitted: String, current: String): String {
        if (current.isEmpty()) return submitted
        if (current == submitted || (submitted.isNotEmpty() && current.startsWith("$submitted\n\n"))) return current
        return "$submitted\n\n$current"
    }

    fun failedAttachments(
        submitted: List<AidenAttachmentReference>,
        current: List<AidenAttachmentReference>
    ): List<AidenAttachmentReference> {
        val combined = submitted + current
        val seen = mutableSetOf<String>()
        return combined.filter { seen.add(it.id) }
    }
}

data class AidenChatModelSelection(
    val providerId: String?,
    val modelId: String?,
    val thinkingLevel: String?
)

object AidenChatModelAuthority {
    /** Agent-backed providers (mirroring the Mac's ACP harness list) run only in
     *  chats open on the Mac, so the host leaves them out of the phone's catalog. */
    val macOnlyAgentProviders: Map<String, String> = mapOf("antigravity" to "Google Antigravity")

    /** For a chat the Mac last answered with a Mac-only agent model, which model
     *  replies from this phone use instead. Null when the chat's own model is
     *  available here, or for Bot chats, whose model is fixed. */
    fun macOnlyAgentNotice(chat: AidenChat, catalog: AidenModelCatalog?, replyModelLabel: String?): String? {
        if (chat.isBotChat) return null
        val providerId = chat.providerId ?: return null
        val agentLabel = macOnlyAgentProviders[providerId] ?: return null
        if (catalog?.providers?.any { it.id == providerId } == true) return null
        return if (replyModelLabel != null) {
            "This chat used $agentLabel, which runs only on your computer. Replies from here use $replyModelLabel."
        } else {
            "This chat used $agentLabel, which runs only on your computer. Choose a model for replies from here."
        }
    }

    fun resolvedSelection(
        chat: AidenChat,
        catalog: AidenModelCatalog?,
        selectedProviderId: String?,
        selectedModelId: String?,
        selectedThinkingLevel: String?,
        remembered: AidenChatModelSelection? = null,
        hasExplicitSelection: Boolean = false
    ): AidenChatModelSelection {
        if (chat.isBotChat) {
            val provider = catalog?.providers?.firstOrNull { it.id == chat.providerId }
            val model = provider?.models?.firstOrNull { it.id == chat.modelId }
            return AidenChatModelSelection(
                providerId = chat.providerId,
                modelId = chat.modelId,
                thinkingLevel = model?.effectiveThinkingLevel
            )
        }

        if (catalog == null) {
            if (!hasExplicitSelection && chat.messages.isNotEmpty() && chat.providerId != null && chat.modelId != null) {
                return AidenChatModelSelection(
                    chat.providerId, chat.modelId,
                    if (selectedProviderId == chat.providerId && selectedModelId == chat.modelId) selectedThinkingLevel else null
                )
            }
            return AidenChatModelSelection(
                providerId = selectedProviderId,
                modelId = selectedModelId,
                thinkingLevel = selectedThinkingLevel
            )
        }

        // Cache-seeded selections are not user choices. Until the person picks,
        // a populated chat follows its refreshed host pair, even without a
        // remembered default. Explicit unsent choices stay with this chat.
        if (!hasExplicitSelection && chat.messages.isNotEmpty()) {
            ownSelection(chat, catalog, selectedProviderId, selectedModelId, selectedThinkingLevel)?.let { return it }
        }
        if (!hasExplicitSelection) rememberedSelection(catalog, remembered)?.let { return it }

        val selectedProvider = catalog.providers.firstOrNull { it.id == selectedProviderId }
        val chatProvider = catalog.providers.firstOrNull { it.id == chat.providerId }
        val providerId = selectedProvider?.id ?: chatProvider?.id
            ?: catalog.defaults["providerId"] ?: catalog.visibleProviders.firstOrNull()?.id
        val provider = catalog.providers.firstOrNull { it.id == providerId }
        val selectedModel = selectedProvider?.let { currentProvider ->
            selectedModelId?.takeIf { candidate -> currentProvider.models.any { it.id == candidate } }
        }
        val chatModel = chat.modelId?.takeIf { candidate ->
            chatProvider?.id == providerId && provider?.models?.any { it.id == candidate } == true
        }
        val modelId = selectedModel ?: chatModel
            ?: catalog.defaults["modelId"]?.takeIf { candidate ->
                provider?.models?.any { it.id == candidate } == true
            } ?: provider?.visibleModels?.firstOrNull()?.id
        val model = provider?.models?.firstOrNull { it.id == modelId }
        return AidenChatModelSelection(
            providerId = providerId,
            modelId = modelId,
            thinkingLevel = selectedThinkingLevel ?: model?.effectiveThinkingLevel
        )
    }

    /**
     * The chat's own provider/model pair, when the host still offers it.
     * Hidden models stay usable here, as they do for existing chats on the Mac.
     */
    fun ownSelection(
        chat: AidenChat,
        catalog: AidenModelCatalog,
        selectedProviderId: String?,
        selectedModelId: String?,
        selectedThinkingLevel: String?
    ): AidenChatModelSelection? {
        val providerId = chat.providerId ?: return null
        val modelId = chat.modelId ?: return null
        val provider = catalog.providers.firstOrNull { it.id == providerId } ?: return null
        val model = provider.models.firstOrNull { it.id == modelId } ?: return null
        val keepsLevel = selectedProviderId == providerId && selectedModelId == modelId
        val levels = model.thinkingLevels.orEmpty()
        val thinkingLevel = selectedThinkingLevel?.takeIf { keepsLevel && it in levels } ?: model.effectiveThinkingLevel
        return AidenChatModelSelection(providerId, modelId, thinkingLevel)
    }

    /**
     * The per-host remembered choice applies only when the host's current
     * inventory still offers it as a visible provider/model pair. A missing
     * or hidden pair returns null so the caller falls back to the chat's pair
     * and then the host defaults; a stale thinking level falls back to the
     * model's own default rather than sending an unsupported level.
     */
    fun rememberedSelection(
        catalog: AidenModelCatalog,
        remembered: AidenChatModelSelection?
    ): AidenChatModelSelection? {
        val providerId = remembered?.providerId ?: return null
        val modelId = remembered.modelId ?: return null
        val provider = catalog.visibleProviders.firstOrNull { it.id == providerId } ?: return null
        val model = provider.visibleModels.firstOrNull { it.id == modelId } ?: return null
        val levels = model.thinkingLevels.orEmpty()
        val thinkingLevel = remembered.thinkingLevel?.takeIf { it in levels } ?: model.effectiveThinkingLevel
        return AidenChatModelSelection(providerId, modelId, thinkingLevel)
    }

    fun turnSelection(
        chat: AidenChat,
        selectedProviderId: String?,
        selectedModelId: String?,
        selectedThinkingLevel: String?
    ): AidenChatModelSelection {
        return AidenChatModelSelection(
            providerId = if (chat.isBotChat) chat.providerId else selectedProviderId,
            modelId = if (chat.isBotChat) chat.modelId else selectedModelId,
            thinkingLevel = selectedThinkingLevel
        )
    }
}

/**
 * A string that reads as null when the value is anything else, so one
 * malformed additive field never fails its row.
 */
object AidenTolerantStringSerializer : KSerializer<String?> {
    override val descriptor: SerialDescriptor =
        PrimitiveSerialDescriptor("AidenTolerantString", PrimitiveKind.STRING).nullable

    @OptIn(kotlinx.serialization.ExperimentalSerializationApi::class)
    override fun serialize(encoder: Encoder, value: String?) {
        if (value == null) encoder.encodeNull() else encoder.encodeString(value)
    }

    override fun deserialize(decoder: Decoder): String? {
        val json = decoder as? JsonDecoder ?: return decoder.decodeString()
        val primitive = json.decodeJsonElement() as? JsonPrimitive ?: return null
        return if (primitive.isString) primitive.content.takeIf { it.length <= 64 } else null
    }
}

/** A `true` marker: any other value, `false` included, reads as null. */
object AidenTolerantTrueSerializer : KSerializer<Boolean?> {
    override val descriptor: SerialDescriptor =
        PrimitiveSerialDescriptor("AidenTolerantTrue", PrimitiveKind.BOOLEAN).nullable

    @OptIn(kotlinx.serialization.ExperimentalSerializationApi::class)
    override fun serialize(encoder: Encoder, value: Boolean?) {
        if (value == true) encoder.encodeBoolean(true) else encoder.encodeNull()
    }

    override fun deserialize(decoder: Decoder): Boolean? {
        val json = decoder as? JsonDecoder ?: return decoder.decodeBoolean().takeIf { it }
        val primitive = json.decodeJsonElement() as? JsonPrimitive ?: return null
        if (primitive.isString) return null
        return primitive.content.toBooleanStrictOrNull()?.takeIf { it }
    }
}

/** An RFC 3339 time that reads as null when malformed. */
object AidenTolerantInstantSerializer : KSerializer<Instant?> {
    override val descriptor: SerialDescriptor =
        PrimitiveSerialDescriptor("AidenTolerantInstant", PrimitiveKind.STRING).nullable

    @OptIn(kotlinx.serialization.ExperimentalSerializationApi::class)
    override fun serialize(encoder: Encoder, value: Instant?) {
        if (value == null) encoder.encodeNull()
        else encoder.encodeString(InstantIso8601Serializer.millisecondFormat.format(value))
    }

    override fun deserialize(decoder: Decoder): Instant? {
        val text = AidenTolerantStringSerializer.deserialize(decoder) ?: return null
        return runCatching { Instant.parse(text) }.getOrNull()
    }
}

/** A positive integer that reads as null when malformed, zero or negative. */
object AidenTolerantPositiveIntSerializer : KSerializer<Int?> {
    override val descriptor: SerialDescriptor =
        PrimitiveSerialDescriptor("AidenTolerantPositiveInt", PrimitiveKind.INT).nullable

    @OptIn(kotlinx.serialization.ExperimentalSerializationApi::class)
    override fun serialize(encoder: Encoder, value: Int?) {
        if (value == null) encoder.encodeNull() else encoder.encodeInt(value)
    }

    override fun deserialize(decoder: Decoder): Int? {
        val json = decoder as? JsonDecoder ?: return decoder.decodeInt()
        val primitive = json.decodeJsonElement() as? JsonPrimitive ?: return null
        if (primitive.isString) return null
        return primitive.content.toIntOrNull()?.takeIf { it > 0 }
    }
}
