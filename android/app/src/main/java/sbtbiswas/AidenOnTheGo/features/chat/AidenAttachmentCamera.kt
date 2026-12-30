package sbtbiswas.AidenOnTheGo.features.chat

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.ImageFormat
import android.graphics.Matrix
import android.net.Uri
import android.provider.Settings
import android.util.Size
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageCapture
import androidx.camera.core.ImageCaptureException
import androidx.camera.core.ImageProxy
import androidx.camera.core.Preview
import androidx.camera.core.resolutionselector.ResolutionSelector
import androidx.camera.core.resolutionselector.ResolutionStrategy
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ChevronLeft
import androidx.compose.material.icons.filled.FlipCameraAndroid
import androidx.compose.material.icons.filled.PhotoCamera
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.disabled
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.core.graphics.scale
import androidx.exifinterface.media.ExifInterface
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import androidx.lifecycle.compose.LocalLifecycleOwner
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.File
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.math.max
import kotlin.math.roundToInt
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.remote.AidenAttachmentPreparation
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAnimatedFullScreenModal
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenModalDismiss
import sbtbiswas.AidenOnTheGo.ui.theme.aidenFilledButtonColors
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion

/** The iOS-compatible state machine for the in-app attachment camera. */
sealed interface AidenAttachmentCameraStatus {
    data object Idle : AidenAttachmentCameraStatus
    data object RequestingPermission : AidenAttachmentCameraStatus
    data object Configuring : AidenAttachmentCameraStatus
    data object Ready : AidenAttachmentCameraStatus
    data object Capturing : AidenAttachmentCameraStatus
    data object Denied : AidenAttachmentCameraStatus
    data object Restricted : AidenAttachmentCameraStatus
    data object Unavailable : AidenAttachmentCameraStatus
    data object Interrupted : AidenAttachmentCameraStatus
    data class Failed(val message: String) : AidenAttachmentCameraStatus
}

enum class AidenAttachmentCameraAccess { GRANTED, REQUESTABLE, BLOCKED, UNAVAILABLE }

/**
 * Camera access from hardware availability and Android's permission state. Once the
 * person has denied camera access without a rationale, the system dialog will not show
 * again, so the only way forward is Aiden's settings page.
 */
fun aidenAttachmentCameraAccess(
    hasCamera: Boolean,
    granted: Boolean,
    askedBefore: Boolean,
    showRationale: Boolean
): AidenAttachmentCameraAccess = when {
    !hasCamera -> AidenAttachmentCameraAccess.UNAVAILABLE
    granted -> AidenAttachmentCameraAccess.GRANTED
    askedBefore && !showRationale -> AidenAttachmentCameraAccess.BLOCKED
    else -> AidenAttachmentCameraAccess.REQUESTABLE
}

object AidenAttachmentCameraPermissionPolicy {
    fun status(
        hasCamera: Boolean,
        access: AidenAttachmentCameraAccess
    ): AidenAttachmentCameraStatus = when {
        !hasCamera || access == AidenAttachmentCameraAccess.UNAVAILABLE -> AidenAttachmentCameraStatus.Unavailable
        access == AidenAttachmentCameraAccess.GRANTED -> AidenAttachmentCameraStatus.Configuring
        access == AidenAttachmentCameraAccess.BLOCKED -> AidenAttachmentCameraStatus.Denied
        else -> AidenAttachmentCameraStatus.RequestingPermission
    }
}

/** A bounded JPEG captured in-app for the chat composer. */
class AidenCapturedPhoto(
    val bytes: ByteArray,
    val fileName: String = AidenAttachmentCamera.DEFAULT_FILE_NAME,
    val mimeType: String = AidenAttachmentCamera.MIME_TYPE
) {
    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is AidenCapturedPhoto) return false
        return fileName == other.fileName && mimeType == other.mimeType && bytes.contentEquals(other.bytes)
    }

    override fun hashCode(): Int {
        var result = bytes.contentHashCode()
        result = 31 * result + fileName.hashCode()
        result = 31 * result + mimeType.hashCode()
        return result
    }
}

/**
 * EXIF and CameraX orientation helpers shared by captures, previews, and thumbnails.
 * CameraX leaves JPEG pixels in sensor orientation; the resulting bitmap or re-encoded
 * JPEG must always be upright.
 */
object AidenImageOrientation {
    fun exifOrientation(bytes: ByteArray): Int = runCatching {
        ByteArrayInputStream(bytes).use { stream ->
            ExifInterface(stream).getAttributeInt(
                ExifInterface.TAG_ORIENTATION,
                ExifInterface.ORIENTATION_NORMAL
            )
        }
    }.getOrDefault(ExifInterface.ORIENTATION_NORMAL)

    fun rotationDegrees(orientation: Int): Int = when (orientation) {
        ExifInterface.ORIENTATION_ROTATE_90 -> 90
        ExifInterface.ORIENTATION_ROTATE_180 -> 180
        ExifInterface.ORIENTATION_ROTATE_270 -> 270
        else -> 0
    }

    /**
     * CameraX's live image rotation is authoritative for a capture; the EXIF tag is the
     * fallback when the buffer arrives without orientation metadata.
     */
    fun captureRotationDegrees(orientation: Int, imageInfoRotationDegrees: Int): Int {
        val imageInfo = ((imageInfoRotationDegrees % 360) + 360) % 360
        return if (imageInfo != 0) imageInfo else rotationDegrees(orientation)
    }

    internal fun needsTransform(orientation: Int): Boolean = when (orientation) {
        ExifInterface.ORIENTATION_FLIP_HORIZONTAL,
        ExifInterface.ORIENTATION_ROTATE_180,
        ExifInterface.ORIENTATION_FLIP_VERTICAL,
        ExifInterface.ORIENTATION_TRANSPOSE,
        ExifInterface.ORIENTATION_ROTATE_90,
        ExifInterface.ORIENTATION_TRANSVERSE,
        ExifInterface.ORIENTATION_ROTATE_270 -> true
        else -> false
    }

    internal fun apply(bitmap: Bitmap, orientation: Int): Bitmap {
        val matrix = Matrix()
        when (orientation) {
            ExifInterface.ORIENTATION_FLIP_HORIZONTAL -> matrix.setScale(-1f, 1f)
            ExifInterface.ORIENTATION_ROTATE_180 -> matrix.setRotate(180f)
            ExifInterface.ORIENTATION_FLIP_VERTICAL -> matrix.setScale(1f, -1f)
            ExifInterface.ORIENTATION_TRANSPOSE -> {
                matrix.setRotate(90f)
                matrix.postScale(-1f, 1f)
            }
            ExifInterface.ORIENTATION_ROTATE_90 -> matrix.setRotate(90f)
            ExifInterface.ORIENTATION_TRANSVERSE -> {
                matrix.setRotate(-90f)
                matrix.postScale(-1f, 1f)
            }
            ExifInterface.ORIENTATION_ROTATE_270 -> matrix.setRotate(-90f)
            else -> return bitmap
        }
        return Bitmap.createBitmap(bitmap, 0, 0, bitmap.width, bitmap.height, matrix, true)
    }

    internal fun applyCapture(bitmap: Bitmap, rotationDegrees: Int, orientation: Int): Bitmap {
        val rotation = captureRotationDegrees(orientation, rotationDegrees)
        if (rotation == 0) {
            return if (needsTransform(orientation)) apply(bitmap, orientation) else bitmap
        }
        val matrix = Matrix().apply { postRotate(rotation.toFloat()) }
        return Bitmap.createBitmap(bitmap, 0, 0, bitmap.width, bitmap.height, matrix, true)
    }
}

/**
 * Reusable CameraX capture helpers. Captures stay in memory (or an app-private cache
 * file) and never need a FileProvider or a manifest change.
 */
object AidenAttachmentCamera {
    const val DEFAULT_FILE_NAME = "Camera Photo.jpg"
    const val MIME_TYPE = "image/jpeg"
    const val MAXIMUM_CAPTURE_DIMENSION = 2_560
    const val MAXIMUM_CAPTURE_BYTES = 8 * 1_048_576
    const val TEMPORARY_CAPTURE_MAX_AGE_MS = 24 * 60 * 60 * 1000L
    const val MAXIMUM_TEMPORARY_CAPTURES = 24

    fun withinCaptureBounds(
        width: Int,
        height: Int,
        byteCount: Int,
        maxDimension: Int = MAXIMUM_CAPTURE_DIMENSION,
        maxBytes: Int = MAXIMUM_CAPTURE_BYTES
    ): Boolean = width > 0 && height > 0 &&
        max(width, height) <= maxDimension &&
        byteCount in 1..maxBytes

    internal fun jpegBytesFromImageProxy(image: ImageProxy): ByteArray? {
        if (image.format == ImageFormat.JPEG) {
            val plane = image.planes.firstOrNull() ?: return null
            val buffer = plane.buffer.duplicate()
            if (!buffer.hasRemaining()) return null
            val bytes = ByteArray(buffer.remaining())
            buffer.get(bytes)
            return bytes
        }
        val bitmap = image.toBitmap()
        return try {
            val output = ByteArrayOutputStream()
            if (!bitmap.compress(Bitmap.CompressFormat.JPEG, 86, output)) return null
            output.toByteArray()
        } finally {
            bitmap.recycle()
        }
    }

    internal fun boundedJpeg(bytes: ByteArray?, rotationDegrees: Int = 0): ByteArray? {
        if (bytes == null || bytes.isEmpty()) return null
        if (bytes.size > AidenAttachmentPreparation.MAXIMUM_SOURCE_IMAGE_BYTES) return null
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
        val width = bounds.outWidth
        val height = bounds.outHeight
        if (width <= 0 || height <= 0) return null
        val exifOrientation = AidenImageOrientation.exifOrientation(bytes)
        val needsOrientation = AidenImageOrientation.captureRotationDegrees(
            exifOrientation,
            rotationDegrees
        ) != 0 || AidenImageOrientation.needsTransform(exifOrientation)
        if (!needsOrientation && withinCaptureBounds(width, height, bytes.size)) return bytes

        val decodeOptions = BitmapFactory.Options().apply {
            var sample = 1
            while (max(width, height) / (sample * 2) >= MAXIMUM_CAPTURE_DIMENSION) sample *= 2
            inSampleSize = sample
        }
        val decoded = BitmapFactory.decodeByteArray(bytes, 0, bytes.size, decodeOptions) ?: return null
        try {
            val oriented = AidenImageOrientation.applyCapture(decoded, rotationDegrees, exifOrientation)
            try {
                val scaled = scaleToFit(oriented, MAXIMUM_CAPTURE_DIMENSION)
                try {
                    for (quality in intArrayOf(86, 72, 58)) {
                        val output = ByteArrayOutputStream()
                        if (!scaled.compress(Bitmap.CompressFormat.JPEG, quality, output)) continue
                        val encoded = output.toByteArray()
                        if (encoded.isNotEmpty() && encoded.size <= MAXIMUM_CAPTURE_BYTES) return encoded
                    }
                } finally {
                    if (scaled !== oriented) scaled.recycle()
                }
            } finally {
                if (oriented !== decoded) oriented.recycle()
            }
        } finally {
            decoded.recycle()
        }
        return null
    }

    private fun scaleToFit(bitmap: Bitmap, maxDimension: Int): Bitmap {
        val edge = max(bitmap.width, bitmap.height)
        if (edge <= maxDimension) return bitmap
        val ratio = maxDimension.toFloat() / edge.toFloat()
        val width = max(1, (bitmap.width * ratio).roundToInt())
        val height = max(1, (bitmap.height * ratio).roundToInt())
        return bitmap.scale(width, height)
    }

    /** Writes the capture to an app-private cache file and returns a readable file URI. */
    suspend fun saveTemporaryCapture(context: Context, photo: AidenCapturedPhoto): Uri? =
        withContext(Dispatchers.IO) {
            runCatching {
                val directory = File(context.cacheDir, "composer-captures").apply { mkdirs() }
                pruneStaleTemporaryCaptures(directory, System.currentTimeMillis())
                val safeName = photo.fileName
                    .replace(Regex("[^A-Za-z0-9._ -]"), "_")
                    .ifBlank { DEFAULT_FILE_NAME }
                val file = File(directory, "${System.currentTimeMillis()}_$safeName")
                file.writeBytes(photo.bytes)
                Uri.fromFile(file)
            }.getOrNull()
        }

    /** Removes expired composer captures and caps the cache directory to its newest files. */
    fun pruneStaleTemporaryCaptures(
        directory: File,
        nowMs: Long,
        maxAgeMs: Long = TEMPORARY_CAPTURE_MAX_AGE_MS,
        maxFiles: Int = MAXIMUM_TEMPORARY_CAPTURES
    ): Int {
        val files = directory.listFiles()?.filter { it.isFile } ?: return 0
        var deleted = 0
        val fresh = ArrayList<File>(files.size)
        for (file in files) {
            if (nowMs - file.lastModified() > maxAgeMs) {
                if (file.delete()) deleted++
            } else {
                fresh.add(file)
            }
        }
        if (fresh.size > maxFiles) {
            fresh.sortBy { it.lastModified() }
            for (index in 0 until fresh.size - maxFiles) {
                if (fresh[index].delete()) deleted++
            }
        }
        return deleted
    }

    /** The bounded resolution selector used by the preview capture use case. */
    internal fun captureResolutionSelector(): ResolutionSelector =
        ResolutionSelector.Builder()
            .setResolutionStrategy(
                ResolutionStrategy(
                    Size(MAXIMUM_CAPTURE_DIMENSION, MAXIMUM_CAPTURE_DIMENSION),
                    ResolutionStrategy.FALLBACK_RULE_CLOSEST_LOWER_THEN_HIGHER
                )
            )
            .build()
}

/** Picks the requested lens, or the only lens this device has, for single-camera hardware. */
fun aidenFallbackLensFacing(
    requestedLensFacing: Int,
    hasBackCamera: Boolean,
    hasFrontCamera: Boolean
): Int = when {
    requestedLensFacing == CameraSelector.LENS_FACING_BACK && hasBackCamera -> CameraSelector.LENS_FACING_BACK
    requestedLensFacing == CameraSelector.LENS_FACING_FRONT && hasFrontCamera -> CameraSelector.LENS_FACING_FRONT
    hasBackCamera -> CameraSelector.LENS_FACING_BACK
    hasFrontCamera -> CameraSelector.LENS_FACING_FRONT
    else -> requestedLensFacing
}

fun aidenCanSwitchCamera(hasBackCamera: Boolean, hasFrontCamera: Boolean): Boolean =
    hasBackCamera && hasFrontCamera

private fun Context.findAttachmentCameraActivity(): Activity? =
    generateSequence(this) { (it as? ContextWrapper)?.baseContext }
        .filterIsInstance<Activity>()
        .firstOrNull()

private fun Context.openAidenAttachmentCameraSettings() {
    runCatching {
        startActivity(
            Intent(
                Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                Uri.fromParts("package", packageName, null)
            ).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        )
    }
}

@Composable
fun AidenAttachmentCameraSheet(
    onBack: () -> Unit,
    onCaptured: (AidenCapturedPhoto) -> Unit,
    onDismiss: () -> Unit = onBack
) {
    var pendingExitAction by remember { mutableStateOf<(() -> Unit)?>(null) }
    AidenAnimatedFullScreenModal(
        onDismissRequest = { (pendingExitAction ?: onDismiss)() }
    ) {
        val modalDismiss = LocalAidenModalDismiss.current
        AidenAttachmentCameraPanel(
            onBack = {
                pendingExitAction = onBack
                modalDismiss?.invoke() ?: onBack()
            },
            onCaptured = onCaptured
        )
    }
}

/**
 * Full-screen CameraX preview with permission handling matching iOS
 * `AidenAttachmentCameraPanel`: back, capture and switch-camera controls over a black
 * viewfinder, with denied/unavailable/failed status messages.
 */
@Composable
fun AidenAttachmentCameraPanel(
    onBack: () -> Unit,
    onCaptured: (AidenCapturedPhoto) -> Unit,
    modifier: Modifier = Modifier
) {
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val hasCamera = remember(context) {
        context.packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY)
    }
    fun isGranted(): Boolean = ContextCompat.checkSelfPermission(
        context,
        Manifest.permission.CAMERA
    ) == PackageManager.PERMISSION_GRANTED
    fun showsRationale(): Boolean = context.findAttachmentCameraActivity()?.let {
        ActivityCompat.shouldShowRequestPermissionRationale(it, Manifest.permission.CAMERA)
    } ?: false

    var granted by remember { mutableStateOf(isGranted()) }
    var showRationale by remember { mutableStateOf(showsRationale()) }
    var askedBefore by rememberSaveable { mutableStateOf(false) }
    var autoRequested by rememberSaveable { mutableStateOf(false) }
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) {
        granted = isGranted()
        showRationale = showsRationale()
    }
    val permissionLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission()
    ) { result ->
        askedBefore = true
        granted = result
        showRationale = showsRationale()
    }
    LaunchedEffect(hasCamera) {
        if (hasCamera && !granted && !autoRequested) {
            autoRequested = true
            permissionLauncher.launch(Manifest.permission.CAMERA)
        }
    }

    val access = aidenAttachmentCameraAccess(hasCamera, granted, askedBefore, showRationale)
    var lensFacing by rememberSaveable { mutableIntStateOf(CameraSelector.LENS_FACING_BACK) }
    var hasBackCamera by remember { mutableStateOf(false) }
    var hasFrontCamera by remember { mutableStateOf(false) }
    val canSwitchCamera = aidenCanSwitchCamera(hasBackCamera, hasFrontCamera)
    var cameraStatus by remember {
        mutableStateOf<AidenAttachmentCameraStatus>(AidenAttachmentCameraStatus.Idle)
    }
    val cameraFailedMessage = stringResource(R.string.composer_parity_camera_failed_detail)
    var captureTarget by remember { mutableStateOf<ImageCapture?>(null) }
    var isCapturing by remember { mutableStateOf(false) }
    var captureFailed by remember { mutableStateOf(false) }
    val disposed = remember { AtomicBoolean(false) }
    val providerFuture = remember(context) { ProcessCameraProvider.getInstance(context) }
    val mainExecutor = remember(context) { ContextCompat.getMainExecutor(context) }
    val cameraExecutor = remember { Executors.newSingleThreadExecutor() }
    val previewView = remember(context) {
        PreviewView(context).apply {
            implementationMode = PreviewView.ImplementationMode.COMPATIBLE
            scaleType = PreviewView.ScaleType.FILL_CENTER
        }
    }

    DisposableEffect(Unit) {
        onDispose {
            disposed.set(true)
            if (providerFuture.isDone) runCatching { providerFuture.get().unbindAll() }
            cameraExecutor.shutdown()
        }
    }

    LaunchedEffect(access, lensFacing, lifecycleOwner) {
        if (access != AidenAttachmentCameraAccess.GRANTED) {
            if (providerFuture.isDone) runCatching { providerFuture.get().unbindAll() }
            captureTarget = null
            cameraStatus = AidenAttachmentCameraPermissionPolicy.status(hasCamera, access)
            return@LaunchedEffect
        }
        cameraStatus = AidenAttachmentCameraStatus.Configuring
        providerFuture.addListener({
            if (disposed.get()) return@addListener
            try {
                val provider = providerFuture.get()
                provider.unbindAll()
                val availableBack = runCatching {
                    provider.hasCamera(CameraSelector.DEFAULT_BACK_CAMERA)
                }.getOrDefault(false)
                val availableFront = runCatching {
                    provider.hasCamera(CameraSelector.DEFAULT_FRONT_CAMERA)
                }.getOrDefault(false)
                hasBackCamera = availableBack
                hasFrontCamera = availableFront
                val effectiveLens = aidenFallbackLensFacing(
                    lensFacing,
                    hasBackCamera = availableBack,
                    hasFrontCamera = availableFront
                )
                if (effectiveLens != lensFacing) {
                    lensFacing = effectiveLens
                    return@addListener
                }
                val preview = Preview.Builder().build().also {
                    it.setSurfaceProvider(previewView.surfaceProvider)
                }
                val imageCapture = ImageCapture.Builder()
                    .setCaptureMode(ImageCapture.CAPTURE_MODE_MINIMIZE_LATENCY)
                    .setResolutionSelector(AidenAttachmentCamera.captureResolutionSelector())
                    .build()
                val selector = CameraSelector.Builder().requireLensFacing(lensFacing).build()
                provider.bindToLifecycle(lifecycleOwner, selector, preview, imageCapture)
                captureTarget = imageCapture
                captureFailed = false
                isCapturing = false
                cameraStatus = AidenAttachmentCameraStatus.Ready
            } catch (_: Exception) {
                captureTarget = null
                cameraStatus = AidenAttachmentCameraStatus.Failed(cameraFailedMessage)
            }
        }, mainExecutor)
    }

    val captureFailedMessage = stringResource(R.string.composer_parity_camera_capture_failed)
    fun takePhoto() {
        val imageCapture = captureTarget ?: return
        if (isCapturing || cameraStatus != AidenAttachmentCameraStatus.Ready) return
        isCapturing = true
        captureFailed = false
        cameraStatus = AidenAttachmentCameraStatus.Capturing
        imageCapture.takePicture(
            cameraExecutor,
            object : ImageCapture.OnImageCapturedCallback() {
                override fun onCaptureSuccess(image: ImageProxy) {
                    val photoBytes = try {
                        AidenAttachmentCamera.boundedJpeg(
                            AidenAttachmentCamera.jpegBytesFromImageProxy(image),
                            image.imageInfo.rotationDegrees
                        )
                    } catch (_: Exception) {
                        null
                    } finally {
                        runCatching { image.close() }
                    }
                    if (disposed.get()) return
                    mainExecutor.execute {
                        if (disposed.get()) return@execute
                        isCapturing = false
                        cameraStatus = AidenAttachmentCameraStatus.Ready
                        if (photoBytes != null) {
                            onCaptured(AidenCapturedPhoto(photoBytes))
                        } else {
                            captureFailed = true
                        }
                    }
                }

                override fun onError(exception: ImageCaptureException) {
                    if (disposed.get()) return
                    mainExecutor.execute {
                        if (disposed.get()) return@execute
                        isCapturing = false
                        cameraStatus = AidenAttachmentCameraStatus.Ready
                        captureFailed = true
                    }
                }
            }
        )
    }

    Box(
        modifier = modifier
            .fillMaxSize()
            .background(Color.Black)
            .systemBarsPadding()
    ) {
        if (access == AidenAttachmentCameraAccess.GRANTED) {
            AndroidView(
                factory = { previewView },
                modifier = Modifier.fillMaxSize()
            )
        }

        Box(
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .fillMaxWidth()
                .height(180.dp)
                .background(
                    Brush.verticalGradient(
                        colors = listOf(Color.Transparent, Color.Black.copy(alpha = 0.48f))
                    )
                )
        )

        when {
            !hasCamera || access == AidenAttachmentCameraAccess.UNAVAILABLE -> AidenCameraStatusMessage(
                title = stringResource(R.string.composer_parity_camera_unavailable_title),
                detail = stringResource(R.string.composer_parity_camera_unavailable_detail)
            )
            access == AidenAttachmentCameraAccess.REQUESTABLE -> AidenCameraStatusMessage(
                title = stringResource(R.string.composer_parity_camera_permission_title),
                detail = stringResource(R.string.composer_parity_camera_request_detail),
                actionLabel = stringResource(R.string.composer_parity_camera_allow),
                onAction = { permissionLauncher.launch(Manifest.permission.CAMERA) }
            )
            access == AidenAttachmentCameraAccess.BLOCKED -> AidenCameraStatusMessage(
                title = stringResource(R.string.composer_parity_camera_permission_title),
                detail = stringResource(R.string.composer_parity_camera_permission_detail),
                actionLabel = stringResource(R.string.composer_parity_camera_open_settings),
                onAction = { context.openAidenAttachmentCameraSettings() }
            )
            else -> when (val status = cameraStatus) {
                AidenAttachmentCameraStatus.Idle,
                AidenAttachmentCameraStatus.RequestingPermission,
                AidenAttachmentCameraStatus.Configuring -> Box(
                    modifier = Modifier.fillMaxSize(),
                    contentAlignment = Alignment.Center
                ) {
                    val startingLabel = stringResource(R.string.composer_parity_camera_starting)
                    CircularProgressIndicator(
                        color = Color.White,
                        modifier = Modifier
                            .size(36.dp)
                            .semantics { contentDescription = startingLabel }
                    )
                }
                AidenAttachmentCameraStatus.Unavailable -> AidenCameraStatusMessage(
                    title = stringResource(R.string.composer_parity_camera_unavailable_title),
                    detail = stringResource(R.string.composer_parity_camera_unavailable_detail)
                )
                AidenAttachmentCameraStatus.Interrupted -> AidenCameraStatusMessage(
                    title = stringResource(R.string.composer_parity_camera_paused_title),
                    detail = stringResource(R.string.composer_parity_camera_paused_detail)
                )
                AidenAttachmentCameraStatus.Denied,
                AidenAttachmentCameraStatus.Restricted -> AidenCameraStatusMessage(
                    title = stringResource(R.string.composer_parity_camera_permission_title),
                    detail = stringResource(R.string.composer_parity_camera_permission_detail),
                    actionLabel = stringResource(R.string.composer_parity_camera_open_settings),
                    onAction = { context.openAidenAttachmentCameraSettings() }
                )
                is AidenAttachmentCameraStatus.Failed -> AidenCameraStatusMessage(
                    title = stringResource(R.string.composer_parity_camera_unavailable_title),
                    detail = status.message
                )
                AidenAttachmentCameraStatus.Ready,
                AidenAttachmentCameraStatus.Capturing -> Unit
            }
        }

        val reduceMotion = aidenReduceMotion()
        val showCaptureFailed = access == AidenAttachmentCameraAccess.GRANTED && captureFailed &&
            (cameraStatus == AidenAttachmentCameraStatus.Ready || cameraStatus == AidenAttachmentCameraStatus.Capturing)
        AnimatedVisibility(
            visible = showCaptureFailed,
            enter = fadeIn(AidenMotion.nonSpatial(reduceMotion)) + slideInVertically(AidenMotion.short(reduceMotion)) { it / 2 },
            exit = fadeOut(AidenMotion.nonSpatial(reduceMotion)) + slideOutVertically(AidenMotion.short(reduceMotion)) { it / 2 },
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .padding(bottom = 112.dp)
        ) {
            Text(
                text = captureFailedMessage,
                style = MaterialTheme.typography.labelMedium,
                fontWeight = FontWeight.SemiBold,
                color = Color.White,
                modifier = Modifier
                    .background(Color.Black.copy(alpha = 0.58f), CircleShape)
                    .padding(horizontal = 12.dp, vertical = 8.dp)
            )
        }

        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .fillMaxWidth()
                .padding(horizontal = 25.dp, vertical = 25.dp)
        ) {
            AidenCameraCircularButton(
                icon = Icons.Default.ChevronLeft,
                label = stringResource(R.string.composer_parity_camera_back),
                enabled = true,
                onClick = onBack
            )
            Spacer(modifier = Modifier.weight(1f))
            AidenCameraCaptureButton(
                enabled = access == AidenAttachmentCameraAccess.GRANTED &&
                    cameraStatus == AidenAttachmentCameraStatus.Ready &&
                    !isCapturing,
                capturing = isCapturing,
                label = stringResource(R.string.composer_parity_camera_take_photo),
                onClick = ::takePhoto
            )
            Spacer(modifier = Modifier.weight(1f))
            if (canSwitchCamera) {
                AidenCameraCircularButton(
                    icon = Icons.Default.FlipCameraAndroid,
                    label = stringResource(R.string.composer_parity_camera_switch),
                    enabled = access == AidenAttachmentCameraAccess.GRANTED &&
                        cameraStatus == AidenAttachmentCameraStatus.Ready &&
                        !isCapturing,
                    onClick = {
                        lensFacing = if (lensFacing == CameraSelector.LENS_FACING_BACK) {
                            CameraSelector.LENS_FACING_FRONT
                        } else {
                            CameraSelector.LENS_FACING_BACK
                        }
                    }
                )
            } else {
                Spacer(modifier = Modifier.size(AidenUi.MinimumTouchTarget))
            }
        }
    }
}

@Composable
private fun AidenCameraStatusMessage(
    title: String,
    detail: String,
    actionLabel: String? = null,
    onAction: (() -> Unit)? = null
) {
    Column(
        modifier = Modifier
            .fillMaxSize()
            .padding(32.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center
    ) {
        Icon(
            imageVector = Icons.Default.PhotoCamera,
            contentDescription = null,
            tint = Color.White,
            modifier = Modifier.size(32.dp)
        )
        Spacer(modifier = Modifier.height(12.dp))
        Text(
            text = title,
            style = MaterialTheme.typography.titleMedium,
            color = Color.White,
            textAlign = TextAlign.Center
        )
        Spacer(modifier = Modifier.height(6.dp))
        Text(
            text = detail,
            style = MaterialTheme.typography.bodySmall,
            color = Color.White.copy(alpha = 0.72f),
            textAlign = TextAlign.Center
        )
        if (actionLabel != null && onAction != null) {
            Spacer(modifier = Modifier.height(16.dp))
            Button(
                onClick = onAction,
                colors = aidenFilledButtonColors(),
                shape = AidenShape.Button,
                modifier = Modifier.heightIn(min = AidenUi.MinimumTouchTarget)
            ) {
                Text(text = actionLabel, fontWeight = FontWeight.SemiBold)
            }
        }
    }
}

@Composable
private fun AidenCameraCircularButton(
    icon: ImageVector,
    label: String,
    enabled: Boolean,
    onClick: () -> Unit
) {
    IconButton(
        onClick = onClick,
        enabled = enabled,
        modifier = Modifier
            .size(AidenUi.MinimumTouchTarget)
            .clip(CircleShape)
            .background(Color.Black.copy(alpha = 0.54f))
            .semantics { contentDescription = label }
    ) {
        Icon(
            imageVector = icon,
            contentDescription = null,
            tint = Color.White.copy(alpha = if (enabled) 1f else 0.45f),
            modifier = Modifier.size(22.dp)
        )
    }
}

@Composable
private fun AidenCameraCaptureButton(
    enabled: Boolean,
    capturing: Boolean,
    label: String,
    onClick: () -> Unit
) {
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .size(66.dp)
            .clip(CircleShape)
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .semantics {
                contentDescription = label
                if (!enabled) disabled()
            }
    ) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .padding(7.dp)
                .clip(CircleShape)
                .background(Color.White.copy(alpha = if (enabled) 1f else 0.48f))
        )
        Box(
            modifier = Modifier
                .fillMaxSize()
                .border(width = 4.dp, color = Color.White.copy(alpha = 0.72f), shape = CircleShape)
        )
        if (capturing) {
            CircularProgressIndicator(
                color = Color.Black,
                strokeWidth = 2.dp,
                modifier = Modifier.size(22.dp)
            )
        }
    }
}
