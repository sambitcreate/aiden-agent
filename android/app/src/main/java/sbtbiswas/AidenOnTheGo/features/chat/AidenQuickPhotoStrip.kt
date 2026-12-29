package sbtbiswas.AidenOnTheGo.features.chat

import android.content.ContentResolver
import android.content.ContentUris
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.Build
import android.provider.MediaStore
import android.util.Size
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Image
import androidx.compose.material.icons.filled.PhotoCamera
import androidx.compose.material.icons.filled.PhotoLibrary
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size as ComposeSize
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import androidx.core.graphics.scale
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress
import kotlin.math.max

/** One recent device photo shown in the composer's quick photo tray. */
data class AidenRecentPhoto(
    val uri: Uri,
    val displayName: String,
    val dateAddedSeconds: Long
)

/** Shared card sizing for staged and uploading composer attachments (matches iOS). */
object AidenAttachmentCardMetrics {
    val imageSide = 72.dp
    val fileWidth = 114.dp
    val fileHeight = 72.dp
    val cornerRadius = 15.dp
    const val previewMaxPixelDimension = 280
    const val fullPreviewMaxPixelDimension = 1_440
}

/** Per-attachment upload phase shown over a composer card. */
sealed interface AidenAttachmentUploadState {
    data object Ready : AidenAttachmentUploadState
    data object Queued : AidenAttachmentUploadState
    data object Preparing : AidenAttachmentUploadState
    data class Uploading(val fraction: Float) : AidenAttachmentUploadState {
        val clampedFraction: Float
            get() = if (fraction.isNaN()) 0f else fraction.coerceIn(0f, 1f)
        val percent: Int
            get() = kotlin.math.floor(clampedFraction * 100f).toInt().coerceIn(0, 100)
    }
    data class Failed(val message: String? = null) : AidenAttachmentUploadState
}

/** Pure geometry/visibility rules for [AidenAttachmentProgressRing]. */
object AidenAttachmentProgressRingModel {
    const val MINIMUM_SWEEP = 0.10f
    const val QUEUED_SWEEP = 0.22f
    const val PREPARING_SWEEP = 0.30f
    const val QUEUED_OPACITY = 0.62f

    fun isRingVisible(state: AidenAttachmentUploadState): Boolean = when (state) {
        AidenAttachmentUploadState.Ready, is AidenAttachmentUploadState.Failed -> false
        AidenAttachmentUploadState.Queued,
        AidenAttachmentUploadState.Preparing,
        is AidenAttachmentUploadState.Uploading -> true
    }

    fun isFailed(state: AidenAttachmentUploadState): Boolean = state is AidenAttachmentUploadState.Failed

    fun isSpinning(state: AidenAttachmentUploadState): Boolean = state is AidenAttachmentUploadState.Preparing

    fun trimEnd(state: AidenAttachmentUploadState): Float = when (state) {
        AidenAttachmentUploadState.Ready -> 0f
        AidenAttachmentUploadState.Queued -> QUEUED_SWEEP
        AidenAttachmentUploadState.Preparing -> PREPARING_SWEEP
        is AidenAttachmentUploadState.Uploading -> max(MINIMUM_SWEEP, state.clampedFraction)
        is AidenAttachmentUploadState.Failed -> 0f
    }

    fun strokeOpacity(state: AidenAttachmentUploadState): Float =
        if (state is AidenAttachmentUploadState.Queued) QUEUED_OPACITY else 1f
}

/** The required photo-library permission for a given Android SDK level. */
fun aidenMediaPermissionForSdk(sdkInt: Int): String =
    aidenMediaPermissionsForSdk(sdkInt).first()

/** The runtime photo permissions to request for a given Android SDK level. */
fun aidenMediaPermissionsForSdk(sdkInt: Int): List<String> = when {
    sdkInt >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE -> listOf(
        READ_MEDIA_IMAGES_PERMISSION,
        READ_MEDIA_VISUAL_USER_SELECTED_PERMISSION
    )
    sdkInt >= Build.VERSION_CODES.TIRAMISU -> listOf(READ_MEDIA_IMAGES_PERMISSION)
    else -> listOf(READ_EXTERNAL_STORAGE_PERMISSION)
}

private const val READ_MEDIA_IMAGES_PERMISSION = "android.permission.READ_MEDIA_IMAGES"
private const val READ_MEDIA_VISUAL_USER_SELECTED_PERMISSION =
    "android.permission.READ_MEDIA_VISUAL_USER_SELECTED"
private const val READ_EXTERNAL_STORAGE_PERMISSION = "android.permission.READ_EXTERNAL_STORAGE"

/** Whether the right media permission for the SDK level is granted. */
fun aidenHasMediaReadAccess(
    sdkInt: Int,
    imagePermissionGranted: Boolean,
    externalPermissionGranted: Boolean,
    selectedPhotosGranted: Boolean = false
): Boolean = when {
    sdkInt >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE ->
        imagePermissionGranted || selectedPhotosGranted
    sdkInt >= Build.VERSION_CODES.TIRAMISU -> imagePermissionGranted
    else -> externalPermissionGranted
}

fun aidenHasMediaReadPermission(context: Context): Boolean {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
        val image = ContextCompat.checkSelfPermission(
            context,
            READ_MEDIA_IMAGES_PERMISSION
        ) == PackageManager.PERMISSION_GRANTED
        val selected = Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE &&
            ContextCompat.checkSelfPermission(
                context,
                READ_MEDIA_VISUAL_USER_SELECTED_PERMISSION
            ) == PackageManager.PERMISSION_GRANTED
        return aidenHasMediaReadAccess(Build.VERSION.SDK_INT, image, false, selected)
    }
    val external = ContextCompat.checkSelfPermission(
        context,
        READ_EXTERNAL_STORAGE_PERMISSION
    ) == PackageManager.PERMISSION_GRANTED
    return aidenHasMediaReadAccess(Build.VERSION.SDK_INT, false, external)
}

/**
 * MediaStore recent-photo query and bounded thumbnail decoding on Dispatchers.IO.
 * Missing media permission simply yields an empty list: the tray still offers the
 * system photo picker and camera.
 */
object AidenPhotoLibrary {
    const val MAXIMUM_RECENT_PHOTOS = 12
    const val THUMBNAIL_PIXEL_SIZE = 256
    private const val MAXIMUM_CACHE_ENTRIES = 32
    private const val MAXIMUM_CACHE_BYTES = 12 * 1_048_576

    private val cacheLock = Any()
    private val cache = object : LinkedHashMap<String, Bitmap>(MAXIMUM_CACHE_ENTRIES, 0.75f, true) {}
    private var cacheBytes = 0L

    suspend fun recentPhotos(
        context: Context,
        limit: Int = MAXIMUM_RECENT_PHOTOS
    ): List<AidenRecentPhoto> = withContext(Dispatchers.IO) {
        val take = limit.coerceIn(0, MAXIMUM_RECENT_PHOTOS)
        if (take == 0) return@withContext emptyList()
        val resolver = context.contentResolver
        val projection = arrayOf(
            MediaStore.Images.Media._ID,
            MediaStore.Images.Media.DISPLAY_NAME,
            MediaStore.Images.Media.DATE_ADDED
        )
        val collected = ArrayList<AidenRecentPhoto>(take)
        runCatching {
            resolver.query(
                MediaStore.Images.Media.EXTERNAL_CONTENT_URI,
                projection,
                null,
                null,
                "${MediaStore.Images.Media.DATE_ADDED} DESC"
            )?.use { cursor ->
                val idIndex = cursor.getColumnIndexOrThrow(MediaStore.Images.Media._ID)
                val nameIndex = cursor.getColumnIndex(MediaStore.Images.Media.DISPLAY_NAME)
                val dateIndex = cursor.getColumnIndex(MediaStore.Images.Media.DATE_ADDED)
                while (cursor.moveToNext() && collected.size < take) {
                    val id = cursor.getLong(idIndex)
                    val name = if (nameIndex >= 0) cursor.getString(nameIndex).orEmpty() else ""
                    val date = if (dateIndex >= 0) cursor.getLong(dateIndex) else 0L
                    val uri = ContentUris.withAppendedId(
                        MediaStore.Images.Media.EXTERNAL_CONTENT_URI,
                        id
                    )
                    collected.add(AidenRecentPhoto(uri, name, date))
                }
            }
        }
        collected
    }

    fun peekThumbnail(uri: Uri, pixelSize: Int = THUMBNAIL_PIXEL_SIZE): Bitmap? =
        synchronized(cacheLock) { cache[cacheKey(uri, pixelSize)] }

    fun clearCache() {
        synchronized(cacheLock) {
            cache.clear()
            cacheBytes = 0L
        }
    }

    suspend fun loadThumbnail(
        context: Context,
        uri: Uri,
        pixelSize: Int = THUMBNAIL_PIXEL_SIZE
    ): Bitmap? = withContext(Dispatchers.IO) {
        peekThumbnail(uri, pixelSize)?.let { return@withContext it }
        val resolver = context.contentResolver
        val loaded = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            runCatching {
                resolver.loadThumbnail(uri, Size(pixelSize, pixelSize), null)
            }.getOrNull()
        } else {
            null
        }
        val bounded = loaded?.let { boundBitmap(it, pixelSize) }
            ?: decodeSampled(resolver, uri, pixelSize)
        if (bounded != null) putThumbnail(uri, pixelSize, bounded)
        bounded
    }

    private fun cacheKey(uri: Uri, pixelSize: Int): String = "$uri@$pixelSize"

    private fun putThumbnail(uri: Uri, pixelSize: Int, bitmap: Bitmap) {
        val cost = bitmap.allocationByteCount.toLong()
        if (cost > MAXIMUM_CACHE_BYTES) return
        synchronized(cacheLock) {
            val key = cacheKey(uri, pixelSize)
            cache.remove(key)?.let { cacheBytes -= it.allocationByteCount.toLong() }
            while (cache.isNotEmpty() &&
                (cacheBytes + cost > MAXIMUM_CACHE_BYTES || cache.size >= MAXIMUM_CACHE_ENTRIES)
            ) {
                val oldest = cache.entries.firstOrNull() ?: break
                cacheBytes -= oldest.value.allocationByteCount.toLong()
                cache.remove(oldest.key)
            }
            cache[key] = bitmap
            cacheBytes += cost
        }
    }

    private fun boundBitmap(bitmap: Bitmap, maxPixelSize: Int): Bitmap {
        val edge = max(bitmap.width, bitmap.height)
        if (edge <= maxPixelSize) return bitmap
        val ratio = maxPixelSize.toFloat() / edge.toFloat()
        val width = max(1, (bitmap.width * ratio).toInt())
        val height = max(1, (bitmap.height * ratio).toInt())
        val scaled = bitmap.scale(width, height)
        if (scaled !== bitmap) bitmap.recycle()
        return scaled
    }

    private fun decodeSampled(
        resolver: ContentResolver,
        uri: Uri,
        pixelSize: Int
    ): Bitmap? {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        runCatching {
            resolver.openInputStream(uri)?.use { BitmapFactory.decodeStream(it, null, bounds) }
        }
        val width = bounds.outWidth
        val height = bounds.outHeight
        if (width <= 0 || height <= 0) return null
        var sample = 1
        while (max(width, height) / (sample * 2) >= pixelSize) sample *= 2
        val options = BitmapFactory.Options().apply { inSampleSize = sample }
        val decoded = runCatching {
            resolver.openInputStream(uri)?.use { BitmapFactory.decodeStream(it, null, options) }
        }.getOrNull() ?: return null
        return boundBitmap(decoded, pixelSize)
    }
}

/** Bounded, access-ordered cache used for decoded thumbnails. */
internal class AidenBoundedLruCache<K, V>(
    private val maximumEntries: Int,
    private val maximumBytes: Long,
    private val sizeOf: (V) -> Long
) {
    private val entries = LinkedHashMap<K, V>(maximumEntries.coerceAtLeast(0), 0.75f, true)
    private var totalBytes = 0L

    val size: Int
        get() = synchronized(this) { entries.size }

    val bytes: Long
        get() = synchronized(this) { totalBytes }

    fun peek(key: K): V? = synchronized(this) { entries[key] }

    fun put(key: K, value: V): Boolean {
        val cost = sizeOf(value).coerceAtLeast(0L)
        if (maximumEntries <= 0 || cost > maximumBytes) return false
        return synchronized(this) {
            entries.remove(key)?.let { totalBytes -= sizeOf(it) }
            while (entries.isNotEmpty() && entries.size >= maximumEntries) {
                val oldest = entries.entries.firstOrNull() ?: break
                totalBytes -= sizeOf(oldest.value)
                entries.remove(oldest.key)
            }
            while (entries.isNotEmpty() && totalBytes + cost > maximumBytes) {
                val oldest = entries.entries.firstOrNull() ?: break
                totalBytes -= sizeOf(oldest.value)
                entries.remove(oldest.key)
            }
            entries[key] = value
            totalBytes += cost
            true
        }
    }

    fun evict(key: K): V? = synchronized(this) {
        entries.remove(key)?.also { totalBytes -= sizeOf(it) }
    }

    fun clear() {
        synchronized(this) {
            entries.clear()
            totalBytes = 0L
        }
    }
}

/**
 * Bounded LRU cache and downsampler for pending composer attachment previews.
 * The optional loader runs on Dispatchers.IO; camera/quick-photo selections can also
 * seed a bounded thumbnail by file name so it appears immediately when the pending reference lands.
 */
internal object AidenPendingAttachmentThumbnails {
    private const val MAXIMUM_ENTRIES = 24
    private const val MAXIMUM_BYTES = 16 * 1_048_576L
    private const val MAXIMUM_SEEDED_ENTRIES = 8
    private const val MAXIMUM_SEEDED_BYTES = 4 * 1_048_576L

    private val cache = AidenBoundedLruCache<String, Bitmap>(
        maximumEntries = MAXIMUM_ENTRIES,
        maximumBytes = MAXIMUM_BYTES,
        sizeOf = { it.allocationByteCount.toLong() }
    )
    private val seeded = AidenBoundedLruCache<String, Bitmap>(
        maximumEntries = MAXIMUM_SEEDED_ENTRIES,
        maximumBytes = MAXIMUM_SEEDED_BYTES,
        sizeOf = { it.allocationByteCount.toLong() }
    )

    suspend fun rememberForName(name: String, bytes: ByteArray) {
        if (name.isBlank() || bytes.isEmpty()) return
        val bitmap = withContext(Dispatchers.IO) { decodeBounded(bytes) } ?: return
        seeded.put(name, bitmap)
    }

    fun peek(id: String): Bitmap? = cache.peek(id)

    fun evict(id: String) {
        cache.evict(id)
    }

    fun clear() {
        cache.clear()
        seeded.clear()
    }

    suspend fun load(
        id: String,
        name: String,
        loader: (suspend () -> ByteArray?)?
    ): Bitmap? {
        cache.peek(id)?.let { return it }
        return withContext(Dispatchers.IO) {
            val bytes = runCatching { loader?.invoke() }.getOrNull()
            val bitmap = if (bytes != null) decodeBounded(bytes) else seeded.evict(name)
            if (bitmap != null) cache.put(id, bitmap)
            bitmap
        }
    }

    fun decodeBounded(
        data: ByteArray,
        maxPixelSize: Int = AidenAttachmentCardMetrics.previewMaxPixelDimension
    ): Bitmap? = runCatching {
        if (data.isEmpty()) return@runCatching null
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(data, 0, data.size, bounds)
        val width = bounds.outWidth
        val height = bounds.outHeight
        if (width <= 0 || height <= 0) return@runCatching null
        var sample = 1
        while (max(width, height) / (sample * 2) >= maxPixelSize) sample *= 2
        val options = BitmapFactory.Options().apply { inSampleSize = sample }
        val decoded = BitmapFactory.decodeByteArray(data, 0, data.size, options) ?: return@runCatching null
        val orientation = AidenImageOrientation.exifOrientation(data)
        val oriented = AidenImageOrientation.apply(decoded, orientation)
        if (oriented !== decoded) decoded.recycle()
        try {
            val edge = max(oriented.width, oriented.height)
            if (edge <= maxPixelSize) return@runCatching oriented
            val ratio = maxPixelSize.toFloat() / edge.toFloat()
            val targetWidth = max(1, (oriented.width * ratio).toInt())
            val targetHeight = max(1, (oriented.height * ratio).toInt())
            val scaled = oriented.scale(targetWidth, targetHeight)
            if (scaled !== oriented) oriented.recycle()
            scaled
        } catch (error: Exception) {
            oriented.recycle()
            throw error
        }
    }.getOrNull()
}

/** Inline circular progress ring centered over an uploading attachment card. */
@Composable
internal fun AidenAttachmentProgressRing(
    state: AidenAttachmentUploadState,
    modifier: Modifier = Modifier,
    tint: Color = Color.White
) {
    if (!AidenAttachmentProgressRingModel.isRingVisible(state)) return
    val reduceMotion = aidenReduceMotion()
    val trimState = animateFloatAsState(
        targetValue = AidenAttachmentProgressRingModel.trimEnd(state),
        animationSpec = if (reduceMotion) snap() else tween(durationMillis = 140, easing = LinearEasing),
        label = "attachment_progress_trim"
    )
    val stillSpin = remember { mutableStateOf(0f) }
    val spinState: State<Float> = if (AidenAttachmentProgressRingModel.isSpinning(state) && !reduceMotion) {
        val transition = rememberInfiniteTransition(label = "attachment_progress_spin")
        transition.animateFloat(
            initialValue = 0f,
            targetValue = 360f,
            animationSpec = infiniteRepeatable(
                animation = tween(durationMillis = 900, easing = LinearEasing),
                repeatMode = RepeatMode.Restart
            ),
            label = "attachment_progress_angle"
        )
    } else {
        stillSpin
    }
    val opacity = AidenAttachmentProgressRingModel.strokeOpacity(state)
    Canvas(modifier = modifier.size(26.dp)) {
        val trim = trimState.value
        val spin = spinState.value
        val strokeWidth = 2.5.dp.toPx()
        val inset = strokeWidth / 2f
        val arcSize = ComposeSize(size.width - strokeWidth, size.height - strokeWidth)
        val topLeft = Offset(inset, inset)
        drawArc(
            color = tint.copy(alpha = 0.28f),
            startAngle = 0f,
            sweepAngle = 360f,
            useCenter = false,
            topLeft = topLeft,
            size = arcSize,
            style = Stroke(width = strokeWidth)
        )
        drawArc(
            color = tint.copy(alpha = opacity),
            startAngle = -90f + spin,
            sweepAngle = 360f * trim,
            useCenter = false,
            topLeft = topLeft,
            size = arcSize,
            style = Stroke(width = strokeWidth, cap = StrokeCap.Round)
        )
    }
}

internal object AidenQuickPhotoStripMetrics {
    val stripHeight = 112.dp
    val tileSize = 88.dp
    val contentPadding = (stripHeight - tileSize) / 2
}

/**
 * Horizontal tray of recent photos with "All photos" (system picker) and "Camera"
 * leading tiles. Recent photos load on Dispatchers.IO only when media permission is
 * granted; without it the leading tiles still work and nothing crashes.
 */
@Composable
fun AidenQuickPhotoStrip(
    onPickPhoto: (Uri) -> Unit,
    onOpenCamera: () -> Unit,
    onOpenLibrary: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val context = LocalContext.current
    var hasPermission by remember(context) { mutableStateOf(aidenHasMediaReadPermission(context)) }
    var photos by remember(context) { mutableStateOf<List<AidenRecentPhoto>>(emptyList()) }
    val permissionLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestMultiplePermissions()
    ) { _ ->
        hasPermission = aidenHasMediaReadPermission(context)
    }
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) {
        hasPermission = aidenHasMediaReadPermission(context)
    }
    LaunchedEffect(context, hasPermission) {
        photos = if (hasPermission) {
            AidenPhotoLibrary.recentPhotos(context.applicationContext)
        } else {
            emptyList()
        }
    }
    val stripDescription = stringResource(R.string.composer_parity_quick_photos)
    Surface(
        color = palette.raised,
        shape = RoundedCornerShape(AidenUi.ComposerRadius),
        modifier = modifier
    ) {
        LazyRow(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
            contentPadding = PaddingValues(AidenQuickPhotoStripMetrics.contentPadding),
            modifier = Modifier
                .fillMaxWidth()
                .height(AidenQuickPhotoStripMetrics.stripHeight)
                .semantics { contentDescription = stripDescription }
        ) {
            item(key = "library") {
                AidenQuickPhotoActionTile(
                    icon = Icons.Default.PhotoLibrary,
                    label = stringResource(R.string.composer_parity_all_photos),
                    onClick = onOpenLibrary
                )
            }
            item(key = "camera") {
                AidenQuickPhotoActionTile(
                    icon = Icons.Default.PhotoCamera,
                    label = stringResource(R.string.composer_parity_camera),
                    onClick = onOpenCamera
                )
            }
            if (!hasPermission) {
                item(key = "allow_photos") {
                    AidenQuickPhotoActionTile(
                        icon = Icons.Default.PhotoLibrary,
                        label = stringResource(R.string.composer_parity_allow_photos),
                        onClick = {
                            permissionLauncher.launch(
                                aidenMediaPermissionsForSdk(Build.VERSION.SDK_INT).toTypedArray()
                            )
                        }
                    )
                }
            }
            items(photos, key = { it.uri.toString() }) { photo ->
                AidenRecentPhotoTile(photo = photo, onPick = { onPickPhoto(photo.uri) })
            }
        }
    }
}

@Composable
private fun AidenQuickPhotoActionTile(
    icon: ImageVector,
    label: String,
    onClick: () -> Unit
) {
    val palette = AidenTheme.palette
    val interaction = remember { MutableInteractionSource() }
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
        modifier = Modifier
            .size(AidenQuickPhotoStripMetrics.tileSize)
            .clip(RoundedCornerShape(AidenAttachmentCardMetrics.cornerRadius))
            .background(MaterialTheme.colorScheme.surfaceContainerHigh)
            .clickable(
                interactionSource = interaction,
                indication = ripple(),
                role = Role.Button,
                onClick = onClick
            )
            .tactilePress(interaction)
            .semantics { contentDescription = label }
    ) {
        Icon(
            imageVector = icon,
            contentDescription = null,
            tint = palette.foreground,
            modifier = Modifier.size(24.dp)
        )
        Spacer(modifier = Modifier.height(6.dp))
        Text(
            text = label,
            style = MaterialTheme.typography.labelSmall,
            color = palette.secondary,
            textAlign = TextAlign.Center,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.padding(horizontal = 6.dp)
        )
    }
}

@Composable
private fun AidenRecentPhotoTile(
    photo: AidenRecentPhoto,
    onPick: () -> Unit
) {
    val palette = AidenTheme.palette
    val context = LocalContext.current
    var bitmap by remember(photo.uri) {
        mutableStateOf(AidenPhotoLibrary.peekThumbnail(photo.uri))
    }
    LaunchedEffect(photo.uri) {
        if (bitmap == null) {
            bitmap = AidenPhotoLibrary.loadThumbnail(context.applicationContext, photo.uri)
        }
    }
    val interaction = remember { MutableInteractionSource() }
    val label = photo.displayName.ifBlank {
        stringResource(R.string.composer_parity_photo_description)
    }
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .size(AidenQuickPhotoStripMetrics.tileSize)
            .clip(RoundedCornerShape(AidenAttachmentCardMetrics.cornerRadius))
            .background(MaterialTheme.colorScheme.surfaceContainerHigh)
            .clickable(
                interactionSource = interaction,
                indication = ripple(),
                role = Role.Button,
                onClick = onPick
            )
            .tactilePress(interaction)
            .semantics { contentDescription = label }
    ) {
        val current = bitmap
        if (current != null) {
            Image(
                bitmap = current.asImageBitmap(),
                contentDescription = null,
                contentScale = ContentScale.Crop,
                modifier = Modifier.fillMaxSize()
            )
        } else {
            Icon(
                imageVector = Icons.Default.Image,
                contentDescription = null,
                tint = palette.secondary,
                modifier = Modifier.size(24.dp)
            )
        }
    }
}
