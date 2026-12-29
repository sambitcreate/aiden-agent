package sbtbiswas.AidenOnTheGo.features.bots

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import okhttp3.Call
import okhttp3.Callback
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Response
import sbtbiswas.AidenOnTheGo.features.chat.ComposerVoiceDraftComposer
import sbtbiswas.AidenOnTheGo.features.remote.AidenAttachmentPreparation
import sbtbiswas.AidenOnTheGo.models.AidenAttachmentContent
import sbtbiswas.AidenOnTheGo.models.AidenAttachmentImageValidation
import sbtbiswas.AidenOnTheGo.models.AidenAttachmentKind
import sbtbiswas.AidenOnTheGo.models.AidenAttachmentReference
import sbtbiswas.AidenOnTheGo.models.AidenAttachmentUpload
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionSendResponse
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionWire
import sbtbiswas.AidenOnTheGo.models.AidenBotWire
import sbtbiswas.AidenOnTheGo.models.AidenBotWireJson
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.models.AidenServer
import sbtbiswas.AidenOnTheGo.models.AidenStreamInputMode
import sbtbiswas.AidenOnTheGo.models.AidenWorkspaceEnvironmentValidation
import sbtbiswas.AidenOnTheGo.models.AidenWorkspaceFileDocument
import sbtbiswas.AidenOnTheGo.models.AidenWorkspaceFileWriteRequest
import sbtbiswas.AidenOnTheGo.networking.AidenProgressRequestBody
import sbtbiswas.AidenOnTheGo.networking.AidenRawAttachmentUpload
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.protocol.AidenBotContractException
import sbtbiswas.AidenOnTheGo.protocol.AidenBotPrivateResponseScope
import sbtbiswas.AidenOnTheGo.protocol.AidenBotPrivateResponseValidator
import sbtbiswas.AidenOnTheGo.protocol.AidenRawJsonDuplicateKeyScanner
import sbtbiswas.AidenOnTheGo.protocol.AidenRetryAfter
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteContractException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteProtocol
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.io.InputStream
import java.time.Instant
import java.util.Base64
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException

/** `bot-attachments-v1` (contract revision 33) bounds and image/text preparation helpers. */
object AidenBotAttachmentPolicy {
    const val FEATURE_TOKEN = "bot-attachments-v1"
    const val MAX_ATTACHMENTS = 10
    const val MAX_IMAGE_BYTES = AidenAttachmentPreparation.MAXIMUM_IMAGE_BYTES
    const val MAX_SOURCE_IMAGE_BYTES = AidenAttachmentPreparation.MAXIMUM_SOURCE_IMAGE_BYTES
    const val MAX_IMAGE_DIMENSION = AidenAttachmentPreparation.MAXIMUM_IMAGE_DIMENSION
    const val MAX_IMAGE_PIXELS = AidenAttachmentPreparation.MAXIMUM_IMAGE_PIXELS
    const val MAX_TEXT_BYTES = AidenAttachmentPreparation.MAXIMUM_TEXT_BYTES
    const val MAX_TEXT_SCALARS = AidenAttachmentPreparation.MAXIMUM_TEXT_SCALARS
    const val MAX_FILENAME_LENGTH = 255
    const val MAX_MIME_TYPE_LENGTH = 120

    /**
     * The Bot session controller trims text before sending and rejects an empty body.
     * A photos-only message is sent with this sentinel and translated back to `text: ""` on the wire.
     */
    const val ATTACHMENT_ONLY_SENTINEL = "\u200B"

    private val REMOTE_ID = Regex("^att_[A-Za-z0-9_-]{43}$")
    private val IMAGE_EXTENSIONS = setOf("png", "jpg", "jpeg", "webp", "heic", "heif", "bmp", "gif")
    private val TEXT_MIME_TYPES = setOf(
        "text/plain", "text/markdown", "text/csv", "application/json", "application/xml",
        "application/yaml", "application/x-yaml", "application/javascript", "application/typescript"
    )

    /** The host announces `bot-attachments-v1` while it stages phone uploads for Bots. */
    fun hostAdvertises(features: List<String>?): Boolean = features?.contains(FEATURE_TOKEN) == true

    /** Live `/server` features decide once answered; the pairing's saved features stand in while connecting. */
    fun supported(server: AidenServer?, installation: AidenInstallation?): Boolean =
        hostAdvertises(server?.features ?: installation?.serverFeatures)

    fun isValidAttachmentId(value: String): Boolean = REMOTE_ID.matches(value)

    fun isImage(mimeType: String, filename: String): Boolean {
        val normalized = mimeType.substringBefore(';').trim().lowercase()
        if (normalized.startsWith("image/")) return true
        val extension = filename.substringAfterLast('.', "").lowercase()
        return extension in IMAGE_EXTENSIONS
    }

    fun canonicalImageMimeType(mimeType: String): String {
        val normalized = mimeType.substringBefore(';').trim().lowercase()
        return if (normalized.startsWith("image/") && normalized.length <= MAX_MIME_TYPE_LENGTH) normalized else "image/jpeg"
    }

    fun canonicalTextMimeType(mimeType: String, filename: String): String? {
        val normalized = mimeType.substringBefore(';').trim().lowercase()
        if (normalized in TEXT_MIME_TYPES) return normalized
        val extension = filename.substringAfterLast('.', "").lowercase()
        return when (extension) {
            "md", "markdown" -> "text/markdown"
            "csv" -> "text/csv"
            "json" -> "application/json"
            "xml" -> "application/xml"
            "yaml", "yml" -> "application/yaml"
            "js", "jsx" -> "application/javascript"
            "ts", "tsx" -> "application/typescript"
            "txt", "swift", "m", "mm", "h", "c", "cc", "cpp", "py", "rb", "go", "rs", "java", "kt", "sh" -> "text/plain"
            else -> null
        }
    }

    fun safeFilename(value: String): String {
        val filtered = value.filter { c -> c.code > 0x1f && c.code != 0x7f && c != '/' && c != '\\' }
        val bounded = filtered.take(MAX_FILENAME_LENGTH).trim()
        return if (bounded.isEmpty()) "Attachment" else bounded
    }
}

/** Whether the Bot composer offers its attachment `+` right now. */
fun aidenBotAttachmentsSupported(server: AidenServer?, installation: AidenInstallation?): Boolean =
    AidenBotAttachmentPolicy.supported(server, installation)

/** One picked photo or file, before it is staged for upload. */
class AidenBotAttachmentInput(
    val filename: String,
    val mimeType: String,
    val bytes: ByteArray?,
    val text: String?
) {
    val kind: AidenAttachmentKind
        get() = if (AidenBotAttachmentPolicy.isImage(mimeType, filename)) AidenAttachmentKind.IMAGE else AidenAttachmentKind.TEXT

    companion object {
        fun image(filename: String, bytes: ByteArray, mimeType: String = "image/jpeg") =
            AidenBotAttachmentInput(filename, mimeType, bytes, null)

        fun text(filename: String, text: String, mimeType: String = "text/plain") =
            AidenBotAttachmentInput(filename, mimeType, null, text)

        fun file(filename: String, mimeType: String, bytes: ByteArray) =
            AidenBotAttachmentInput(filename, mimeType, bytes, null)
    }
}

enum class StagedBotAttachmentStatus { STAGED, UPLOADING, UPLOADED, FAILED }

/**
 * One attachment in the Bot composer: queued, preparing into a bounded image/text upload,
 * uploading with progress, uploaded with its remote reference, or failed with a retry.
 */
class StagedBotAttachment(
    val id: String,
    val filename: String,
    val mimeType: String,
    val kind: AidenAttachmentKind,
    /** The normalized image bytes (when available) or the original file bytes. */
    val bytes: ByteArray? = null,
    /** A bounded preview image's bytes, when this is an image. */
    val thumbnail: ByteArray? = null,
    val status: StagedBotAttachmentStatus = StagedBotAttachmentStatus.STAGED,
    val progress: Float = 0f,
    /** The Mac's single-use upload reference id once uploaded. */
    val attachmentId: String? = null,
    /** The Mac's remote handle; the upload reference id. */
    val handle: String? = null,
    val reference: AidenAttachmentReference? = null,
    val error: String? = null,
    val upload: AidenAttachmentUpload? = null
) {
    val isImage: Boolean get() = kind == AidenAttachmentKind.IMAGE
    val isUploaded: Boolean get() = status == StagedBotAttachmentStatus.UPLOADED && attachmentId != null
    val isBusy: Boolean get() = status == StagedBotAttachmentStatus.STAGED || status == StagedBotAttachmentStatus.UPLOADING
    val isFailed: Boolean get() = status == StagedBotAttachmentStatus.FAILED

    fun copy(
        filename: String = this.filename,
        mimeType: String = this.mimeType,
        bytes: ByteArray? = this.bytes,
        thumbnail: ByteArray? = this.thumbnail,
        status: StagedBotAttachmentStatus = this.status,
        progress: Float = this.progress,
        attachmentId: String? = this.attachmentId,
        handle: String? = this.handle,
        reference: AidenAttachmentReference? = this.reference,
        error: String? = this.error,
        upload: AidenAttachmentUpload? = this.upload
    ): StagedBotAttachment = StagedBotAttachment(
        id = id,
        filename = filename,
        mimeType = mimeType,
        kind = kind,
        bytes = bytes,
        thumbnail = thumbnail,
        status = status,
        progress = progress,
        attachmentId = attachmentId,
        handle = handle,
        reference = reference,
        error = error,
        upload = upload
    )

    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is StagedBotAttachment) return false
        return id == other.id &&
            filename == other.filename &&
            mimeType == other.mimeType &&
            kind == other.kind &&
            bytes.contentEquals(other.bytes) &&
            thumbnail.contentEquals(other.thumbnail) &&
            status == other.status &&
            progress == other.progress &&
            attachmentId == other.attachmentId &&
            handle == other.handle &&
            reference == other.reference &&
            error == other.error &&
            upload == other.upload
    }

    override fun hashCode(): Int {
        var result = id.hashCode()
        result = 31 * result + filename.hashCode()
        result = 31 * result + mimeType.hashCode()
        result = 31 * result + kind.hashCode()
        result = 31 * result + (bytes?.contentHashCode() ?: 0)
        result = 31 * result + (thumbnail?.contentHashCode() ?: 0)
        result = 31 * result + status.hashCode()
        result = 31 * result + progress.hashCode()
        result = 31 * result + (attachmentId?.hashCode() ?: 0)
        result = 31 * result + (handle?.hashCode() ?: 0)
        result = 31 * result + (reference?.hashCode() ?: 0)
        result = 31 * result + (error?.hashCode() ?: 0)
        result = 31 * result + (upload?.hashCode() ?: 0)
        return result
    }
}

/** The four Remote routes Bot attachments use; [AidenRemoteClient] is wired in the default adapter. */
interface AidenBotAttachmentTransport {
    suspend fun uploadAttachment(
        botId: String,
        upload: AidenAttachmentUpload,
        rawImages: Boolean = false,
        onProgress: ((Float) -> Unit)? = null
    ): AidenAttachmentReference

    suspend fun removeAttachment(botId: String, attachmentId: String) {}

    suspend fun downloadAttachmentContent(botId: String, attachmentId: String): AidenAttachmentContent =
        throw AidenRemoteClientException.InvalidResponse()

    suspend fun writeConversationFile(
        chatId: String,
        fileId: String,
        content: String,
        expectedVersion: String
    ): AidenWorkspaceFileDocument = throw AidenRemoteClientException.InvalidResponse()
}

/** The text a mic transcript makes in a Bot's composer, bounded to the message limit. */
object AidenBotVoiceDraft {
    fun append(
        currentDraft: String,
        transcript: String,
        maxLength: Int = AidenBotSessionWire.MAX_MESSAGE_LENGTH
    ): String = ComposerVoiceDraftComposer.composedDraft(currentDraft, transcript).take(maxLength)

    fun bounded(draft: String, maxLength: Int = AidenBotSessionWire.MAX_MESSAGE_LENGTH): String =
        draft.take(maxLength)
}

/**
 * Stages, uploads, retries and removes the photos and files for one Bot chat
 * (`bot-attachments-v1`, revision 33), matching the iOS model's staging lifecycle.
 */
class AidenBotAttachmentController(
    private val botId: String,
    private val transport: AidenBotAttachmentTransport,
    private val rawImages: () -> Boolean = { false },
    private val now: () -> Instant = { Instant.now() },
    private val prepareImage: suspend (ByteArray, String) -> AidenAttachmentUpload.Image = ::aidenDefaultPrepareImage,
    private val prepareText: suspend (ByteArray, String, String) -> AidenAttachmentUpload.Text = ::aidenDefaultPrepareText,
    previewBudgetBytes: Long = AidenSharedImageBytes.DEFAULT_MAX_BYTES
) {
    private val lock = Any()
    private val previews = AidenSharedImageBytes(previewBudgetBytes)
    private val _attachments = MutableStateFlow<List<StagedBotAttachment>>(emptyList())
    val attachments: StateFlow<List<StagedBotAttachment>> = _attachments.asStateFlow()

    private val removedIds = HashSet<String>()
    private val progressPercent = HashMap<String, Int>()

    /** True while leaving would lose staged photos or files (Catch Up's unsaved-attachment guard). */
    val holdsAttachments: Boolean
        get() = _attachments.value.isNotEmpty()

    /** Room left under the 10-attachment message cap. */
    val remainingCapacity: Int
        get() = (AidenBotAttachmentPolicy.MAX_ATTACHMENTS - _attachments.value.size).coerceAtLeast(0)

    /** The + and Send wait while anything is preparing or uploading. */
    val isPreparing: Boolean
        get() = _attachments.value.any { it.isBusy }

    val uploadedCount: Int
        get() = _attachments.value.count { it.status == StagedBotAttachmentStatus.UPLOADED && it.attachmentId != null }

    fun imageData(id: String): ByteArray? = previews[id]

    /**
     * Synchronously inserts optimistic staging cards for the accepted inputs, up to the
     * count cap. Invalid, oversized, or over-cap inputs are not added; callers compare sizes
     * (or use [attach]) to count the rejections.
     */
    fun stage(inputs: List<AidenBotAttachmentInput>): List<StagedBotAttachment> {
        if (inputs.isEmpty()) return emptyList()
        val staged = mutableListOf<StagedBotAttachment>()
        synchronized(lock) {
            var current = _attachments.value
            for (input in inputs) {
                if (current.size >= AidenBotAttachmentPolicy.MAX_ATTACHMENTS) break
                val accepted = validatedInput(input) ?: continue
                val id = UUID.randomUUID().toString()
                val item = StagedBotAttachment(
                    id = id,
                    filename = accepted.filename,
                    mimeType = accepted.mimeType,
                    kind = accepted.kind,
                    bytes = accepted.bytes,
                    thumbnail = if (accepted.kind == AidenAttachmentKind.IMAGE) accepted.bytes else null,
                    status = StagedBotAttachmentStatus.STAGED
                )
                current = current + item
                staged += item
                if (accepted.kind == AidenAttachmentKind.IMAGE) {
                    accepted.bytes?.let { previews.put(id, it) }
                }
            }
            if (staged.isNotEmpty()) _attachments.value = current
        }
        return staged
    }

    /** Stages and uploads each input in order, returning how many could not be added. */
    suspend fun attach(inputs: List<AidenBotAttachmentInput>): Int {
        if (inputs.isEmpty()) return 0
        val staged = stage(inputs)
        val rejected = inputs.size - staged.size
        return rejected + upload(staged.map { it.id })
    }

    /** Uploads the staged items in order; returns how many failed. */
    suspend fun upload(ids: List<String>): Int {
        var failures = 0
        for (id in ids) {
            when (uploadOne(id)) {
                UploadOutcome.UPLOADED, UploadOutcome.SKIPPED -> Unit
                UploadOutcome.FAILED -> failures++
            }
        }
        return failures
    }

    /** Retries one failed attachment. Returns true when it is now uploaded. */
    suspend fun retry(id: String): Boolean {
        val item = item(id) ?: return false
        if (item.status == StagedBotAttachmentStatus.UPLOADED) return true
        if (item.isBusy) return false
        synchronized(lock) {
            if (id in removedIds) return false
            progressPercent.remove(id)
        }
        setItem(id) {
            it.copy(status = StagedBotAttachmentStatus.STAGED, error = null, progress = 0f)
        } ?: return false
        return uploadOne(id) == UploadOutcome.UPLOADED
    }

    /** Retries every failed attachment, returning how many are still failed. */
    suspend fun retryFailed(): Int {
        val failed = _attachments.value.filter { it.status == StagedBotAttachmentStatus.FAILED }.map { it.id }
        return upload(failed)
    }

    /** Removes one staged attachment and takes an uploaded reference off the Mac again. */
    suspend fun remove(id: String) {
        val removed = synchronized(lock) {
            val current = _attachments.value
            val found = current.firstOrNull { it.id == id } ?: return
            removedIds += id
            progressPercent.remove(id)
            _attachments.value = current.filterNot { it.id == id }
            found
        }
        prunePreviews()
        removed.attachmentId?.let { cleanupRemote(it) }
    }

    /**
     * Clears the attachments spent by a message. Uploaded references are not deleted:
     * the send spends them. Returns the items that were cleared.
     */
    fun clearOnSend(): List<StagedBotAttachment> {
        val cleared = clearLocal()
        return cleared
    }

    /** Drops every attachment and best-effort deletes any reference already uploaded. */
    suspend fun discardAll() {
        val cleared = clearLocal()
        for (item in cleared) item.attachmentId?.let { cleanupRemote(it) }
    }

    /** Drops locally staged state without network cleanup; in-flight uploads clean up after themselves. */
    fun cancelPending() {
        clearLocal()
    }

    /** Uploaded references still valid for the next send. */
    fun readyReferences(): List<AidenAttachmentReference> =
        _attachments.value.filter { it.status == StagedBotAttachmentStatus.UPLOADED }
            .mapNotNull { it.reference }
            .filter { it.isValid(now()) }

    fun readyAttachmentIds(): List<String> = readyReferences().map { it.id }

    suspend fun downloadAttachmentContent(attachmentId: String): AidenAttachmentContent? = try {
        val content = transport.downloadAttachmentContent(botId, attachmentId)
        if (content.mimeType == "image/png" || content.mimeType == "image/jpeg") {
            previews.put(attachmentId, content.data)
        }
        content
    } catch (error: CancellationException) {
        throw error
    } catch (_: Exception) {
        null
    }

    suspend fun writeConversationFile(
        chatId: String,
        fileId: String,
        content: String,
        expectedVersion: String
    ): AidenWorkspaceFileDocument? = try {
        transport.writeConversationFile(chatId, fileId, content, expectedVersion)
    } catch (error: CancellationException) {
        throw error
    } catch (_: Exception) {
        null
    }

    private enum class UploadOutcome { UPLOADED, FAILED, SKIPPED }

    private fun validatedInput(input: AidenBotAttachmentInput): AidenBotAttachmentInput? {
        val filename = AidenBotAttachmentPolicy.safeFilename(input.filename)
        return if (input.kind == AidenAttachmentKind.IMAGE) {
            val bytes = input.bytes ?: return null
            if (bytes.isEmpty() || bytes.size > AidenBotAttachmentPolicy.MAX_SOURCE_IMAGE_BYTES) return null
            val mimeType = AidenBotAttachmentPolicy.canonicalImageMimeType(input.mimeType)
            AidenBotAttachmentInput(filename, mimeType, bytes, null)
        } else {
            val bytes = input.bytes ?: input.text?.toByteArray(Charsets.UTF_8) ?: return null
            if (bytes.size > AidenBotAttachmentPolicy.MAX_TEXT_BYTES) return null
            val text = input.text ?: String(bytes, Charsets.UTF_8)
            if (text.codePointCount(0, text.length) > AidenBotAttachmentPolicy.MAX_TEXT_SCALARS) return null
            val mimeType = AidenBotAttachmentPolicy.canonicalTextMimeType(input.mimeType, filename) ?: return null
            AidenBotAttachmentInput(filename, mimeType, bytes, text)
        }
    }

    private suspend fun uploadOne(id: String): UploadOutcome {
        val initial = item(id) ?: return UploadOutcome.SKIPPED
        if (initial.status == StagedBotAttachmentStatus.UPLOADED) return UploadOutcome.UPLOADED
        if (initial.status == StagedBotAttachmentStatus.UPLOADING) return UploadOutcome.SKIPPED
        if (isRemoved(id)) return UploadOutcome.SKIPPED

        setItem(id) { it.copy(status = StagedBotAttachmentStatus.UPLOADING, error = null, progress = 0f) }
            ?: return UploadOutcome.SKIPPED

        val upload = initial.upload ?: try {
            if (initial.kind == AidenAttachmentKind.IMAGE) {
                val bytes = initial.bytes ?: throw AidenRemoteContractException.UnsafePayloadField("image")
                prepareImage(bytes, initial.filename)
            } else {
                val bytes = initial.bytes ?: initial.filename.toByteArray(Charsets.UTF_8)
                prepareText(bytes, initial.filename, initial.mimeType)
            }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            markFailed(id, error)
            return UploadOutcome.FAILED
        }

        if (isRemoved(id) || item(id) == null) return UploadOutcome.SKIPPED

        var normalizedBytes: ByteArray? = null
        if (upload is AidenAttachmentUpload.Image) {
            normalizedBytes = try {
                Base64.getDecoder().decode(upload.data)
            } catch (_: IllegalArgumentException) {
                markFailed(id, IllegalStateException("Invalid image data"))
                return UploadOutcome.FAILED
            }
            previews.put(id, normalizedBytes)
        }

        val prepared = setItem(id) {
            it.copy(
                status = StagedBotAttachmentStatus.UPLOADING,
                filename = upload.name,
                mimeType = upload.mimeType,
                bytes = normalizedBytes ?: it.bytes,
                thumbnail = if (upload is AidenAttachmentUpload.Image) normalizedBytes else it.thumbnail,
                progress = 0f,
                upload = upload,
                error = null
            )
        } ?: run {
            if (isRemoved(id)) return UploadOutcome.SKIPPED
            return UploadOutcome.FAILED
        }
        if (prepared.isFailed) return UploadOutcome.FAILED

        val progress: (Float) -> Unit = { fraction ->
            val clamped = fraction.coerceIn(0f, 1f)
            val percent = (clamped * 100f).toInt()
            val accepted = synchronized(lock) {
                val previous = progressPercent[id] ?: -1
                if (percent > previous) {
                    progressPercent[id] = percent
                    true
                } else {
                    false
                }
            }
            if (accepted) {
                setItem(id) { current ->
                    if (current.status == StagedBotAttachmentStatus.UPLOADING) current.copy(progress = clamped) else current
                }
            }
        }

        val reference = try {
            transport.uploadAttachment(botId, upload, rawImages(), progress)
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            if (isRemoved(id)) return UploadOutcome.SKIPPED
            markFailed(id, error)
            return UploadOutcome.FAILED
        }

        if (isRemoved(id) || item(id) == null) {
            cleanupRemote(reference.id)
            return UploadOutcome.SKIPPED
        }
        if (!reference.isValid(now())) {
            markFailed(id, IllegalStateException("Attachment expired"))
            return UploadOutcome.FAILED
        }

        normalizedBytes?.let { previews.put(reference.id, it) } ?: initial.bytes?.let { previews.put(reference.id, it) }
        val updated = setItem(id) {
            it.copy(
                status = StagedBotAttachmentStatus.UPLOADED,
                progress = 1f,
                attachmentId = reference.id,
                handle = reference.id,
                reference = reference,
                error = null,
                upload = upload,
                bytes = normalizedBytes ?: it.bytes,
                thumbnail = if (upload is AidenAttachmentUpload.Image) normalizedBytes else it.thumbnail
            )
        }
        if (updated == null) {
            cleanupRemote(reference.id)
            return UploadOutcome.SKIPPED
        }
        return UploadOutcome.UPLOADED
    }

    private fun markFailed(id: String, error: Throwable) {
        setItem(id) {
            it.copy(
                status = StagedBotAttachmentStatus.FAILED,
                progress = 0f,
                error = error.message?.takeIf { message -> message.isNotBlank() } ?: error::class.simpleName ?: "Upload failed"
            )
        }
    }

    private fun item(id: String): StagedBotAttachment? = _attachments.value.firstOrNull { it.id == id }

    private fun isRemoved(id: String): Boolean = synchronized(lock) { id in removedIds }

    private fun setItem(id: String, transform: (StagedBotAttachment) -> StagedBotAttachment): StagedBotAttachment? =
        synchronized(lock) {
            val current = _attachments.value
            val index = current.indexOfFirst { it.id == id }
            if (index < 0) return null
            val updated = transform(current[index])
            if (updated != current[index]) {
                _attachments.value = current.toMutableList().also { it[index] = updated }
            }
            updated
        }

    private fun clearLocal(): List<StagedBotAttachment> {
        val cleared = synchronized(lock) {
            val current = _attachments.value
            _attachments.value = emptyList()
            current.forEach {
                removedIds += it.id
                progressPercent.remove(it.id)
            }
            current
        }
        previews.clear()
        return cleared
    }

    private fun prunePreviews() {
        val keep = synchronized(lock) {
            _attachments.value.flatMap { listOfNotNull(it.id, it.attachmentId) }.toSet()
        }
        previews.retainOnly(keep)
    }

    private suspend fun cleanupRemote(attachmentId: String) {
        withContext(NonCancellable) {
            try {
                transport.removeAttachment(botId, attachmentId)
            } catch (error: CancellationException) {
                throw error
            } catch (_: Exception) {
                // Best effort: an unreachable Mac drops an unused reference after ten minutes.
            }
        }
    }
}

private suspend fun aidenDefaultPrepareImage(bytes: ByteArray, filename: String): AidenAttachmentUpload.Image =
    AidenAttachmentPreparation.onWorker {
        AidenAttachmentPreparation.imageUpload(bytes, filename)
    }

private suspend fun aidenDefaultPrepareText(bytes: ByteArray, filename: String, mimeType: String): AidenAttachmentUpload.Text =
    withContext(Dispatchers.IO) {
        AidenAttachmentPreparation.textUpload(bytes, filename, mimeType)
    }

/** Concrete `bot-attachments-v1` routes over the paired [AidenRemoteClient]. */
class AidenRemoteBotAttachmentTransport(private val client: AidenRemoteClient) : AidenBotAttachmentTransport {
    private val http = AidenBotAttachmentHttp(client)

    override suspend fun uploadAttachment(
        botId: String,
        upload: AidenAttachmentUpload,
        rawImages: Boolean,
        onProgress: ((Float) -> Unit)?
    ): AidenAttachmentReference = http.uploadBotAttachment(botId, upload, rawImages, onProgress)

    override suspend fun removeAttachment(botId: String, attachmentId: String) {
        http.removeBotAttachment(botId, attachmentId)
    }

    override suspend fun downloadAttachmentContent(botId: String, attachmentId: String): AidenAttachmentContent =
        http.downloadBotAttachment(botId, attachmentId)

    override suspend fun writeConversationFile(
        chatId: String,
        fileId: String,
        content: String,
        expectedVersion: String
    ): AidenWorkspaceFileDocument = http.writeBotConversationFile(chatId, fileId, content, expectedVersion)
}

/**
 * Adds the stageable `attachmentIds` to a Bot message's `POST /bots/{id}/messages` body while
 * keeping the existing Bot session transport (feed, controls, receipts) untouched.
 */
class AidenBotAttachmentAwareSessionTransport(
    client: AidenRemoteClient,
    private val delegate: AidenBotSessionTransport,
    private val readyReferences: () -> List<AidenAttachmentReference>,
    private val now: () -> Instant = { Instant.now() }
) : AidenBotSessionTransport by delegate {
    private val http = AidenBotAttachmentHttp(client)
    private val retainedByKey = ConcurrentHashMap<UUID, List<AidenAttachmentReference>>()
    private val retainedByMessage = ConcurrentHashMap<String, List<AidenAttachmentReference>>()

    /**
     * Binds the staged references to the next message with this text before the
     * attachment controller clears them, so a message queued while offline still
     * carries them when the feed connects (and a retry keeps them).
     */
    fun expectAttachments(botId: String, text: String, references: List<AidenAttachmentReference>) {
        val valid = references.filter { it.isValid(now()) }
        if (valid.isEmpty()) return
        retainedByMessage[messageKey(botId, text)] = valid
    }

    fun forgetAttachments(botId: String, text: String) {
        retainedByMessage.remove(messageKey(botId, text))
    }

    override suspend fun send(
        botId: String,
        text: String,
        key: UUID,
        whenBusy: AidenStreamInputMode?
    ): AidenBotSessionSendResponse {
        val live = readyReferences().filter { it.isValid(now()) }
        val messageKey = messageKey(botId, text)
        val cached = retainedByKey[key] ?: retainedByMessage[messageKey]
        val references = (cached ?: live).filter { it.isValid(now()) }
        if (references.isEmpty()) {
            return delegate.send(botId, text, key, whenBusy)
        }
        retainedByKey[key] = references
        retainedByMessage[messageKey] = references
        val wireText = if (text == AidenBotAttachmentPolicy.ATTACHMENT_ONLY_SENTINEL) "" else text
        val response = http.sendBotMessage(botId, wireText, whenBusy, references.map { it.id }, key)
        retainedByKey.remove(key)
        if (retainedByMessage[messageKey] === references) retainedByMessage.remove(messageKey)
        return response
    }

    private fun messageKey(botId: String, text: String): String = "$botId\u0000$text"
}

@Serializable
private data class AidenBotAttachmentSendBody(
    val text: String,
    val whenBusy: AidenStreamInputMode? = null,
    val attachmentIds: List<String>? = null
)

private class AidenBotAttachmentHttpResponse(
    val code: Int,
    val bytes: ByteArray,
    val contentType: String?
)

internal class AidenBotAttachmentHttp(private val client: AidenRemoteClient) {
    private val http: OkHttpClient by lazy {
        client.customOkHttpClient ?: AidenRemoteClient.createOkHttpClient("", null, client.endpoint)
    }
    private val json = Json {
        ignoreUnknownKeys = true
        encodeDefaults = true
        explicitNulls = false
    }

    suspend fun uploadBotAttachment(
        botId: String,
        upload: AidenAttachmentUpload,
        rawImages: Boolean,
        onProgress: ((Float) -> Unit)?
    ): AidenAttachmentReference {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        val raw = if (rawImages) AidenRawAttachmentUpload.from(upload) else null
        val bodyBytes = if (raw != null) raw.data else json.encodeToString(AidenAttachmentUpload.serializer(), upload).toByteArray(Charsets.UTF_8)
        val mediaType = (if (raw != null) raw.mimeType else "application/json").toMediaType()
        val headers = if (raw != null) mapOf(AidenRawAttachmentUpload.NAME_HEADER to raw.encodedName) else emptyMap()
        val response = execute(
            method = "POST",
            path = "/bots/$botId/attachments",
            body = AidenProgressRequestBody(bodyBytes, mediaType, onProgress),
            headers = headers,
            acceptedStatus = setOf(201)
        )
        AidenBotPrivateResponseValidator.validate(response.bytes, AidenBotPrivateResponseScope.Root("botAttachmentUpload"))
        return try {
            AidenBotWireJson.json.decodeFromString(AidenAttachmentReference.serializer(), String(response.bytes, Charsets.UTF_8))
        } catch (_: SerializationException) {
            throw AidenBotContractException.InvalidField("attachment reference")
        }
    }

    suspend fun removeBotAttachment(botId: String, attachmentId: String) {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        if (!AidenBotAttachmentPolicy.isValidAttachmentId(attachmentId)) {
            throw AidenBotContractException.InvalidField("attachmentId")
        }
        execute(
            method = "DELETE",
            path = "/bots/$botId/attachments/$attachmentId",
            body = null,
            acceptedStatus = setOf(204)
        )
    }

    suspend fun downloadBotAttachment(botId: String, attachmentId: String): AidenAttachmentContent {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        if (!AidenBotAttachmentPolicy.isValidAttachmentId(attachmentId)) {
            throw AidenBotContractException.InvalidField("attachmentId")
        }
        val response = execute(
            method = "GET",
            path = "/bots/$botId/attachments/$attachmentId/content",
            body = null,
            accept = "image/jpeg, image/png",
            acceptedStatus = setOf(200),
            maximumBytes = AidenAttachmentImageValidation.MAXIMUM_BYTES
        )
        val mimeType = response.contentType?.substringBefore(';')?.trim()?.lowercase()
            ?: throw AidenRemoteClientException.InvalidResponse()
        val data = AidenAttachmentImageValidation.validatedData(response.bytes, mimeType)
            ?: throw AidenRemoteClientException.InvalidResponse()
        return AidenAttachmentContent(data = data, mimeType = mimeType)
    }

    suspend fun writeBotConversationFile(
        chatId: String,
        fileId: String,
        content: String,
        expectedVersion: String
    ): AidenWorkspaceFileDocument {
        val bodyBytes = json.encodeToString(
            AidenWorkspaceFileWriteRequest.serializer(),
            AidenWorkspaceFileWriteRequest(content = content, expectedVersion = expectedVersion)
        ).toByteArray(Charsets.UTF_8)
        val response = execute(
            method = "PUT",
            path = "/bot-conversations/$chatId/files/$fileId",
            body = jsonBody(bodyBytes),
            acceptedStatus = setOf(200)
        )
        val document = try {
            json.decodeFromString(AidenWorkspaceFileDocument.serializer(), String(response.bytes, Charsets.UTF_8))
        } catch (_: SerializationException) {
            throw AidenRemoteClientException.InvalidResponse()
        }
        return AidenWorkspaceEnvironmentValidation.validated(document, fileId)
    }

    suspend fun sendBotMessage(
        botId: String,
        text: String,
        whenBusy: AidenStreamInputMode?,
        attachmentIds: List<String>,
        idempotencyKey: UUID
    ): AidenBotSessionSendResponse {
        AidenBotWire.validateIdentifier(botId, "botId", AidenRemoteProtocol.MAX_BOT_IDENTIFIER_LENGTH)
        if (attachmentIds.size > AidenBotAttachmentPolicy.MAX_ATTACHMENTS ||
            attachmentIds.toSet().size != attachmentIds.size ||
            attachmentIds.any { !AidenBotAttachmentPolicy.isValidAttachmentId(it) }
        ) {
            throw AidenBotContractException.InvalidField("attachmentIds")
        }
        if (text.codePointCount(0, text.length) > AidenBotSessionWire.MAX_MESSAGE_LENGTH ||
            (attachmentIds.isEmpty() && text.isBlank())
        ) {
            throw AidenBotContractException.InvalidField("text")
        }
        val bodyBytes = json.encodeToString(
            AidenBotAttachmentSendBody.serializer(),
            AidenBotAttachmentSendBody(
                text = text,
                whenBusy = whenBusy,
                attachmentIds = attachmentIds.takeIf { it.isNotEmpty() }
            )
        ).toByteArray(Charsets.UTF_8)
        val response = execute(
            method = "POST",
            path = "/bots/$botId/messages",
            body = jsonBody(bodyBytes),
            idempotencyKey = idempotencyKey,
            acceptedStatus = setOf(200, 201, 202)
        )
        AidenRawJsonDuplicateKeyScanner.validate(response.bytes)
        AidenBotPrivateResponseValidator.validate(response.bytes, AidenBotPrivateResponseScope.Root("botSessionSend"))
        return try {
            AidenBotWireJson.json.decodeFromString(
                AidenBotSessionSendResponse.serializer(),
                String(response.bytes, Charsets.UTF_8)
            )
        } catch (_: SerializationException) {
            throw AidenBotContractException.InvalidField("bot response")
        }
    }

    private fun jsonBody(bytes: ByteArray): RequestBody = bytes.toRequestBody("application/json".toMediaType())

    private suspend fun execute(
        method: String,
        path: String,
        body: RequestBody?,
        headers: Map<String, String> = emptyMap(),
        idempotencyKey: UUID? = null,
        accept: String = "application/json",
        acceptedStatus: Set<Int>,
        maximumBytes: Int = AidenRemoteProtocol.MAX_JSON_BODY_BYTES
    ): AidenBotAttachmentHttpResponse = withContext(Dispatchers.IO) {
        val credential = client.credential
        if (credential.isNullOrEmpty()) throw AidenRemoteClientException.MissingCredential
        val builder = Request.Builder()
            .url("${client.endpoint.trimEnd('/')}$path")
            .addHeader("Aiden-Protocol-Version", "1")
            .addHeader("Accept", accept)
            .addHeader("Authorization", "Bearer $credential")
        if (idempotencyKey != null) builder.addHeader("Idempotency-Key", idempotencyKey.toString().lowercase())
        for ((key, value) in headers) builder.addHeader(key, value)
        when (method) {
            "GET" -> builder.get()
            "POST" -> builder.post(body ?: jsonBody(ByteArray(0)))
            "PUT" -> builder.put(body ?: jsonBody(ByteArray(0)))
            "DELETE" -> if (body != null) builder.delete(body) else builder.delete()
            else -> throw IllegalArgumentException("Unsupported method")
        }
        val response = http.newCall(builder.build()).awaitResponse()
        response.use { reply ->
            val bytes = readBounded(reply.body?.byteStream(), maximumBytes)
            if (reply.code !in acceptedStatus) {
                throw AidenRemoteClient.parseError(reply.code, bytes, AidenRetryAfter.parseHeader(reply.header("Retry-After")))
            }
            AidenBotAttachmentHttpResponse(reply.code, bytes, reply.header("Content-Type"))
        }
    }
}

private fun readBounded(stream: InputStream?, maximumBytes: Int): ByteArray {
    if (stream == null) return ByteArray(0)
    stream.use { input ->
        val output = ByteArrayOutputStream(minOf(maximumBytes, 64 * 1024))
        val buffer = ByteArray(16 * 1024)
        var total = 0
        while (true) {
            val read = input.read(buffer)
            if (read < 0) break
            total += read
            if (total > maximumBytes) throw AidenRemoteContractException.PayloadTooLarge
            output.write(buffer, 0, read)
        }
        return output.toByteArray()
    }
}

private suspend fun Call.awaitResponse(): Response = suspendCancellableCoroutine { continuation ->
    continuation.invokeOnCancellation { cancel() }
    enqueue(object : Callback {
        override fun onFailure(call: Call, e: IOException) {
            if (continuation.isActive) continuation.resumeWithException(e)
        }

        override fun onResponse(call: Call, response: Response) {
            if (continuation.isActive) continuation.resume(response) else response.close()
        }
    })
}
