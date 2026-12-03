package sbtbiswas.AidenOnTheGo.features.bots

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Rect
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.withContext
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarUpload
import sbtbiswas.AidenOnTheGo.models.AidenBotDetail
import sbtbiswas.AidenOnTheGo.models.AidenBotSummary
import sbtbiswas.AidenOnTheGo.models.AidenBotSemanticAvatar
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.persistence.AidenBotCache
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteFailureClassification
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteFailurePolicy
import sbtbiswas.AidenOnTheGo.ui.theme.AidenActivityDot
import java.io.ByteArrayOutputStream
import java.security.MessageDigest
import java.util.Base64
import java.util.UUID
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.compose.ui.res.stringResource
import sbtbiswas.AidenOnTheGo.R

sealed class AidenBotGeneratedAvatarError(val messageText: String) : Exception(messageText) {
    object SourceTooLarge : AidenBotGeneratedAvatarError("That image is too large. Choose another image.")
    object UnsupportedImage : AidenBotGeneratedAvatarError("That image format can't be used for a Bot photo.")
    object InvalidImage : AidenBotGeneratedAvatarError("Aiden couldn't prepare that image. Choose another image.")
    object Unavailable : AidenBotGeneratedAvatarError("Reconnect to your paired desktop before saving this Bot photo.")
}

enum class AidenBotGeneratedAvatarPhase {
    IDLE, LOADING, NORMALIZING, READY, UPLOADING, REVERTING, FAILED
}

/** The `If-Match` revision for a photo change: the current photo's revision, else the Bot's. */
fun aidenBotAvatarExpectedRevision(bot: AidenBotSummary): String =
    bot.avatar.asset?.assetRevision ?: bot.revision

fun aidenBotAvatarExpectedRevision(bot: AidenBotDetail): String =
    bot.avatar.asset?.assetRevision ?: bot.revision

fun aidenBotAvatarMutationFailureIsAmbiguous(error: Throwable): Boolean {
    if (error is AidenBotGeneratedAvatarError.Unavailable) return false
    return AidenRemoteFailureClassification.isAmbiguous(
        error,
        AidenRemoteFailurePolicy.BEFORE_EFFECT_REFUSAL
    )
}

object AidenBotGeneratedAvatarNormalizer {
    const val EDGE = 512
    const val MAX_SOURCE_BYTES = 32 * 1024 * 1024
    const val MAXIMUM_SOURCE_BYTES = MAX_SOURCE_BYTES
    const val MAX_OUTPUT_BYTES = 4 * 1024 * 1024
    const val MAXIMUM_OUTPUT_BYTES = MAX_OUTPUT_BYTES
    const val MAX_SOURCE_DIMENSION = 16_384
    const val MAX_SOURCE_PIXELS = 40_000_000

    fun normalize(data: ByteArray): ByteArray {
        if (data.isEmpty() || data.size > MAX_SOURCE_BYTES) {
            throw AidenBotGeneratedAvatarError.SourceTooLarge
        }

        val options = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(data, 0, data.size, options)
        val srcWidth = options.outWidth
        val srcHeight = options.outHeight
        val mimeType = options.outMimeType?.lowercase()

        if (srcWidth <= 0 || srcHeight <= 0 ||
            srcWidth > MAX_SOURCE_DIMENSION || srcHeight > MAX_SOURCE_DIMENSION ||
            srcWidth.toLong() * srcHeight.toLong() > MAX_SOURCE_PIXELS ||
            (mimeType != null && mimeType != "image/png" && mimeType != "image/jpeg" && mimeType != "image/webp")
        ) {
            throw AidenBotGeneratedAvatarError.InvalidImage
        }

        val decodeOptions = BitmapFactory.Options().apply {
            inSampleSize = calculateInSampleSize(srcWidth, srcHeight, 2048, 2048)
        }
        val decoded = BitmapFactory.decodeByteArray(data, 0, data.size, decodeOptions)
            ?: throw AidenBotGeneratedAvatarError.InvalidImage

        val outputBitmap = Bitmap.createBitmap(EDGE, EDGE, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(outputBitmap)
        canvas.drawColor(Color.TRANSPARENT)

        val scale = maxOf(EDGE.toFloat() / decoded.width, EDGE.toFloat() / decoded.height)
        val drawWidth = (decoded.width * scale).toInt()
        val drawHeight = (decoded.height * scale).toInt()
        val left = (EDGE - drawWidth) / 2
        val top = (EDGE - drawHeight) / 2

        val paint = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG)
        val dstRect = Rect(left, top, left + drawWidth, top + drawHeight)
        canvas.drawBitmap(decoded, null, dstRect, paint)

        val stream = ByteArrayOutputStream()
        outputBitmap.compress(Bitmap.CompressFormat.PNG, 100, stream)
        val output = stream.toByteArray()

        if (output.size > MAX_OUTPUT_BYTES) {
            throw AidenBotGeneratedAvatarError.InvalidImage
        }
        return output
    }

    private fun calculateInSampleSize(width: Int, height: Int, reqWidth: Int, reqHeight: Int): Int {
        var inSampleSize = 1
        if (height > reqHeight || width > reqWidth) {
            val halfHeight: Int = height / 2
            val halfWidth: Int = width / 2
            while ((halfHeight / inSampleSize) >= reqHeight && (halfWidth / inSampleSize) >= reqWidth) {
                inSampleSize *= 2
            }
        }
        return inSampleSize
    }

    fun representsSameImage(lhs: ByteArray, rhs: ByteArray): Boolean {
        if (lhs.contentEquals(rhs)) return true
        return try {
            val normLhs = normalize(lhs)
            val normRhs = normalize(rhs)
            val hashLhs = MessageDigest.getInstance("SHA-256").digest(normLhs)
            val hashRhs = MessageDigest.getInstance("SHA-256").digest(normRhs)
            hashLhs.contentEquals(hashRhs)
        } catch (_: Exception) {
            false
        }
    }
}

class AidenBotGeneratedAvatarModel(
    private val coordinator: AidenRemoteCoordinator,
    private val botId: String? = null,
    private val botCache: AidenBotCache? = null,
    private val normalize: (ByteArray) -> ByteArray = AidenBotGeneratedAvatarNormalizer::normalize
) {
    private val _phase = MutableStateFlow(AidenBotGeneratedAvatarPhase.IDLE)
    val phase: StateFlow<AidenBotGeneratedAvatarPhase> = _phase.asStateFlow()

    private val _errorMessage = MutableStateFlow<String?>(null)
    val errorMessage: StateFlow<String?> = _errorMessage.asStateFlow()

    private var currentCandidateData: ByteArray? = null

    val hasCandidate: Boolean
        get() = currentCandidateData != null

    @Volatile private var selection = 0L

    private data class CommittedAvatar(val botId: String, val replaced: String, val assetRevision: String)

    /** The last photo the Mac took, kept until a refreshed Bot that carries it is seen. */
    @Volatile private var committed: CommittedAvatar? = null

    private class UploadAttempt(val botId: String, val revision: String, val data: ByteArray, val key: UUID) {
        fun isFor(botId: String, revision: String, data: ByteArray): Boolean =
            this.botId == botId && this.revision == revision && this.data.contentEquals(data)
    }

    /**
     * An upload whose outcome is unknown. Sending the same photo to the same Bot revision again
     * reuses its `Idempotency-Key`, so the Mac replays what it did rather than taking the photo a
     * second time. A reply, or a refusal that proves nothing was written, ends it.
     */
    @Volatile private var uncertainUpload: UploadAttempt? = null

    /**
     * The If-Match for the next avatar change. A photo the Mac took whose Bot could not be re-read
     * still moved the avatar revision on, so a page holding the older Bot sends the committed one.
     */
    fun expectedAvatarRevision(bot: AidenBotDetail): String {
        val known = aidenBotAvatarExpectedRevision(bot)
        val last = committed ?: return known
        return if (last.botId == bot.id && last.replaced == known) last.assetRevision else known
    }

    /**
     * Decodes and re-encodes off the main thread; a large source can take hundreds of milliseconds.
     * Call it from one thread (the main thread). A later call supersedes an earlier one that is
     * still normalizing: the earlier call then changes nothing and returns false, so its caller
     * must not upload. Returns true when this call's candidate is the current one. An upload that
     * a later call overtakes still finishes on the Mac, but leaves the later candidate's state alone.
     */
    suspend fun setCandidate(data: ByteArray): Boolean {
        val mine = ++selection
        _phase.value = AidenBotGeneratedAvatarPhase.NORMALIZING
        val result = try {
            Result.success(withContext(Dispatchers.Default) { normalize(data) })
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            Result.failure(e)
        }
        if (mine != selection) return false
        result.fold(
            onSuccess = { normalized ->
                currentCandidateData = normalized
                _phase.value = AidenBotGeneratedAvatarPhase.READY
                _errorMessage.value = null
            },
            onFailure = { e ->
                _phase.value = AidenBotGeneratedAvatarPhase.FAILED
                _errorMessage.value = (e as? AidenBotGeneratedAvatarError)?.messageText ?: "Failed to process image"
            }
        )
        return result.isSuccess
    }

    suspend fun ingestCopiedCandidate(bytes: ByteArray) = setCandidate(bytes)

    suspend fun uploadAvatar(
        botId: String,
        revision: String,
        onSuccess: (AidenBotDetail) -> Unit
    ) {
        val mine = selection
        val data = currentCandidateData ?: return
        withContext(Dispatchers.IO) {
            val client = coordinator.client.value ?: run {
                _phase.value = AidenBotGeneratedAvatarPhase.FAILED
                _errorMessage.value = AidenBotGeneratedAvatarError.Unavailable.messageText
                return@withContext
            }

            _phase.value = AidenBotGeneratedAvatarPhase.UPLOADING
            val earlier = uncertainUpload?.takeIf { it.isFor(botId, revision, data) }
            // A retry of an uncertain attempt reuses its key, so the Mac can replay a first try
            // that landed.
            val retried = earlier != null
            val attempt = earlier ?: UploadAttempt(botId, revision, data, UUID.randomUUID())
            uncertainUpload = attempt
            try {
                val base64Data = Base64.getEncoder().encodeToString(data)
                val upload = AidenBotAvatarUpload(data = base64Data)
                val asset = client.putBotAvatar(botId, revision, upload, attempt.key)
                if (uncertainUpload === attempt) uncertainUpload = null
                committed = CommittedAvatar(botId, revision, asset.assetRevision)
                botCache?.putAvatar(botId, asset.assetRevision, data)
                // A pick made during the upload owns the phase and the candidate now.
                if (mine == selection) {
                    _phase.value = AidenBotGeneratedAvatarPhase.IDLE
                    currentCandidateData = null
                }
                // The Mac took this photo even if re-reading the Bot fails; the next change then
                // matches against the committed revision through expectedAvatarRevision.
                val updatedBot = try {
                    client.bot(botId)
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    null
                }
                if (updatedBot != null) {
                    onSuccess(updatedBot)
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                val definite = !aidenBotAvatarMutationFailureIsAmbiguous(e)
                // A definite refusal settles the key even after an uncertain try: kept, every retry
                // past the Mac's idempotency window would reuse a key it no longer knows.
                if (definite && uncertainUpload === attempt) uncertainUpload = null
                if (mine == selection) {
                    _phase.value = AidenBotGeneratedAvatarPhase.FAILED
                    _errorMessage.value = e.message ?: "Avatar upload failed"
                }
                // The refusal can't say whether the earlier uncertain try landed: re-read the Bot so
                // the page shows its photo and the next upload matches its current revision.
                if (definite && retried) {
                    val refreshed = try {
                        client.bot(botId)
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: Exception) {
                        null
                    }
                    if (refreshed != null) onSuccess(refreshed)
                }
            }
        }
    }

    suspend fun deleteAvatar(
        botId: String,
        revision: String,
        onSuccess: (AidenBotDetail) -> Unit
    ) = withContext(Dispatchers.IO) {
        val client = coordinator.client.value ?: run {
            _phase.value = AidenBotGeneratedAvatarPhase.FAILED
            _errorMessage.value = AidenBotGeneratedAvatarError.Unavailable.messageText
            return@withContext
        }

        _phase.value = AidenBotGeneratedAvatarPhase.REVERTING
        try {
            val updatedBot = client.deleteBotAvatar(botId, revision)
            _phase.value = AidenBotGeneratedAvatarPhase.IDLE
            onSuccess(updatedBot)
        } catch (e: Exception) {
            _phase.value = AidenBotGeneratedAvatarPhase.FAILED
            _errorMessage.value = e.message ?: "Avatar revert failed"
        }
    }
}

@Composable
fun AidenBotGeneratedAvatarLifecycleView(
    model: AidenBotGeneratedAvatarModel,
    semanticAvatar: AidenBotSemanticAvatar,
    botName: String,
    modifier: Modifier = Modifier
) {
    val phase by model.phase.collectAsStateWithLifecycle()
    val error by model.errorMessage.collectAsStateWithLifecycle()

    Column(
        modifier = modifier.fillMaxWidth(),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(8.dp)
    ) {
        // Upload and revert write to the desktop, so they show an in-place pending label.
        val pendingLabel = when (phase) {
            AidenBotGeneratedAvatarPhase.UPLOADING -> stringResource(R.string.bot_avatar_saving)
            AidenBotGeneratedAvatarPhase.REVERTING -> stringResource(R.string.bot_avatar_restoring)
            else -> null
        }
        if (pendingLabel != null) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite }
            ) {
                AidenActivityDot()
                Text(pendingLabel, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
        if (error != null) {
            Text(
                text = error ?: "",
                color = aidenBotErrorTextColor(),
                style = MaterialTheme.typography.bodySmall
            )
        }
    }
}
