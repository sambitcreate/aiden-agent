package sbtbiswas.AidenOnTheGo.features.remote

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.OptIn
import androidx.camera.core.CameraSelector
import androidx.camera.core.ExperimentalGetImage
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.Preview
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.EaseInOutCubic
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.QrCode2
import androidx.compose.material.icons.filled.QrCodeScanner
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.filled.Videocam
import androidx.compose.material3.Button
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.google.mlkit.vision.barcode.BarcodeScannerOptions
import com.google.mlkit.vision.barcode.BarcodeScanning
import com.google.mlkit.vision.barcode.common.Barcode
import com.google.mlkit.vision.common.InputImage
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.settings.AidenSettingsDefaults
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.aidenFilledButtonColors
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean

/** Whether the scanner can show the camera, ask for it, or must send the user to Settings. */
enum class AidenCameraAccess { GRANTED, REQUESTABLE, BLOCKED }

/**
 * Camera access from the permission state. Once Aiden has asked and Android no longer
 * offers a rationale, the request dialog will not appear again ("Don't allow" twice, or
 * a policy block), so the only way forward is the app's system settings page.
 */
internal fun aidenCameraAccess(granted: Boolean, askedBefore: Boolean, showRationale: Boolean): AidenCameraAccess = when {
    granted -> AidenCameraAccess.GRANTED
    askedBefore && !showRationale -> AidenCameraAccess.BLOCKED
    else -> AidenCameraAccess.REQUESTABLE
}

/**
 * The Add Computer camera state from the device's camera hardware and Aiden's camera
 * permission state. No camera hardware is unavailable; a granted camera is scanning;
 * any other permission state shows the camera as off with a way back to access.
 */
internal fun aidenPairingCameraState(hasCamera: Boolean, access: AidenCameraAccess): AidenPairingCamera = when {
    !hasCamera -> AidenPairingCamera.UNAVAILABLE
    access == AidenCameraAccess.GRANTED -> AidenPairingCamera.SCANNING
    else -> AidenPairingCamera.DENIED
}

/**
 * Decides whether a decoded QR payload should be delivered to the pairing flow. A failed or used
 * payload matching [ignoredPayload] is passed over in place without tearing down CameraX, while
 * any other payload is delivered as soon as scanning is active again.
 */
internal fun aidenShouldDeliverScannedQr(
    payload: String?,
    ignoredPayload: String?,
    isScanning: Boolean,
    didRecognize: Boolean
): Boolean {
    if (!isScanning || didRecognize) return false
    val value = payload?.takeIf { it.isNotBlank() } ?: return false
    return ignoredPayload == null || value != ignoredPayload
}

private fun Context.findActivity(): Activity? =
    generateSequence(this) { (it as? ContextWrapper)?.baseContext }.filterIsInstance<Activity>().firstOrNull()

/**
 * CameraX and ML Kit QR scanner with an iOS-parity square viewfinder (`AidenScanViewfinder`):
 * white rounded corner brackets with a `palette.success` scan sweep (no dark scrim mask), a
 * `0.92f` green bracket recognition transition when [didRecognize] is true, in-place
 * [ignoredPayload] de-duplication so CameraX is never torn down on a failed code, and a clean
 * placeholder viewfinder box when the device has no camera.
 */
@Composable
fun AidenQRCodeScanner(
    onCodeScanned: (String) -> Unit,
    modifier: Modifier = Modifier,
    ignoredPayload: String? = null,
    didRecognize: Boolean = false,
    isScanning: Boolean = true,
    onCameraStateChanged: (AidenPairingCamera) -> Unit = {}
) {
    val context = LocalContext.current
    val hasCamera = remember(context) {
        context.packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY)
    }
    fun isGranted() = ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED
    fun showsRationale() = context.findActivity()?.let {
        ActivityCompat.shouldShowRequestPermissionRationale(it, Manifest.permission.CAMERA)
    } ?: false
    var granted by remember { mutableStateOf(isGranted()) }
    var showRationale by remember { mutableStateOf(showsRationale()) }
    var askedBefore by rememberSaveable { mutableStateOf(false) }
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

    val access = aidenCameraAccess(granted, askedBefore, showRationale)
    val cameraState = aidenPairingCameraState(hasCamera, access)
    val currentOnCameraStateChanged by rememberUpdatedState(onCameraStateChanged)
    LaunchedEffect(cameraState) { currentOnCameraStateChanged(cameraState) }

    val viewfinderLabel = stringResource(
        if (didRecognize) R.string.pairing_viewfinder_code_found else R.string.pairing_viewfinder_cd
    )

    if (!hasCamera) {
        AidenScanViewfinderBox(
            isScanning = false,
            didRecognize = false,
            accessibilityLabel = viewfinderLabel,
            modifier = modifier
        ) {
            AidenScanViewfinderPlaceholder()
        }
        return
    }

    when (access) {
        AidenCameraAccess.GRANTED -> AidenScanViewfinderBox(
            isScanning = isScanning,
            didRecognize = didRecognize,
            accessibilityLabel = viewfinderLabel,
            modifier = modifier
        ) {
            AidenScanViewfinderPlaceholder()
            CameraPreview(
                onCodeScanned = onCodeScanned,
                ignoredPayload = ignoredPayload,
                didRecognize = didRecognize,
                isScanning = isScanning
            )
        }
        AidenCameraAccess.REQUESTABLE -> AidenCameraPermissionPrompt(
            onEnableCamera = { permissionLauncher.launch(Manifest.permission.CAMERA) },
            modifier = modifier
        )
        AidenCameraAccess.BLOCKED -> AidenCameraPermissionPrompt(
            onEnableCamera = {
                context.startActivity(
                    Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", context.packageName, null))
                        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                )
            },
            blocked = true,
            modifier = modifier
        )
    }
}

@Composable
private fun AidenScanViewfinderBox(
    isScanning: Boolean,
    didRecognize: Boolean,
    accessibilityLabel: String,
    modifier: Modifier = Modifier,
    content: @Composable () -> Unit
) {
    BoxWithConstraints(
        modifier = modifier
            .fillMaxWidth()
            .semantics(mergeDescendants = false) { contentDescription = accessibilityLabel },
        contentAlignment = Alignment.Center
    ) {
        val screenHeight = with(LocalDensity.current) { LocalWindowInfo.current.containerSize.height.toDp() }
        val side = minOf(maxWidth, 320.dp, screenHeight * 0.45f).coerceAtLeast(200.dp)
        Box(
            modifier = Modifier
                .size(side)
                .clip(MaterialTheme.shapes.large),
            contentAlignment = Alignment.Center
        ) {
            content()
            ScannerViewfinderOverlay(
                isScanning = isScanning,
                didRecognize = didRecognize
            )
        }
    }
}

/** Placeholder surface matching iOS `AidenScanViewfinderPlaceholder` when no camera is available or before first frame. */
@Composable
internal fun AidenScanViewfinderPlaceholder(modifier: Modifier = Modifier) {
    val palette = AidenTheme.palette
    Box(
        modifier = modifier
            .fillMaxSize()
            .background(palette.foreground.copy(alpha = 0.82f)),
        contentAlignment = Alignment.Center
    ) {
        Icon(
            imageVector = Icons.Default.QrCode2,
            contentDescription = null,
            tint = palette.canvas.copy(alpha = 0.35f),
            modifier = Modifier.size(64.dp)
        )
    }
}

/**
 * Camera permission explainer. [onEnableCamera] runs exactly once per tap; when [blocked]
 * the action opens Aiden's system settings page instead of the permission dialog.
 */
@Composable
internal fun AidenCameraPermissionPrompt(
    onEnableCamera: () -> Unit,
    modifier: Modifier = Modifier,
    blocked: Boolean = false
) {
    val palette = AidenTheme.palette
    val interaction = remember { MutableInteractionSource() }
    Surface(
        color = AidenSettingsDefaults.groupColor,
        shape = MaterialTheme.shapes.large,
        modifier = modifier.fillMaxWidth()
    ) {
        Column(
            modifier = Modifier.padding(24.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            Icon(
                imageVector = Icons.Default.QrCodeScanner,
                contentDescription = null,
                tint = palette.accent,
                modifier = Modifier.size(48.dp)
            )
            Text(
                text = stringResource(R.string.camera_prompt_title),
                style = MaterialTheme.typography.titleMedium,
                color = palette.foreground,
                textAlign = TextAlign.Center
            )
            Text(
                text = stringResource(if (blocked) R.string.camera_prompt_blocked else R.string.camera_prompt_body),
                style = MaterialTheme.typography.bodyMedium,
                color = palette.secondary,
                textAlign = TextAlign.Center
            )
            Spacer(modifier = Modifier.height(8.dp))
            Button(
                onClick = onEnableCamera,
                interactionSource = interaction,
                colors = aidenFilledButtonColors(),
                shape = AidenShape.Button,
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = AidenUi.MinimumTouchTarget)
                    .tactilePress(interaction)
            ) {
                Icon(
                    if (blocked) Icons.Default.Settings else Icons.Default.Videocam,
                    contentDescription = null,
                    modifier = Modifier.size(18.dp)
                )
                Spacer(modifier = Modifier.width(8.dp))
                Text(
                    stringResource(if (blocked) R.string.camera_open_settings else R.string.camera_enable),
                    fontWeight = FontWeight.SemiBold
                )
            }
        }
    }
}

@OptIn(ExperimentalGetImage::class)
@Composable
private fun CameraPreview(
    onCodeScanned: (String) -> Unit,
    ignoredPayload: String?,
    didRecognize: Boolean,
    isScanning: Boolean
) {
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val mainExecutor = remember(context) { ContextCompat.getMainExecutor(context) }

    val currentOnCodeScanned by rememberUpdatedState(onCodeScanned)
    val currentIgnoredPayload by rememberUpdatedState(ignoredPayload)
    val currentDidRecognize by rememberUpdatedState(didRecognize)
    val currentIsScanning by rememberUpdatedState(isScanning)
    val awaitingAck = remember { AtomicBoolean(false) }

    LaunchedEffect(isScanning, didRecognize, ignoredPayload) {
        if (isScanning && !didRecognize) {
            awaitingAck.set(false)
        }
    }

    val cameraProviderFuture = remember { ProcessCameraProvider.getInstance(context) }
    val scanner = remember {
        val options = BarcodeScannerOptions.Builder()
            .setBarcodeFormats(Barcode.FORMAT_QR_CODE)
            .build()
        BarcodeScanning.getClient(options)
    }

    val cameraExecutor = remember { Executors.newSingleThreadExecutor() }
    // The provider future can complete after the scanner has left composition; the listener
    // must then not bind the camera to the still-resumed host lifecycle.
    val disposed = remember { AtomicBoolean(false) }
    DisposableEffect(Unit) {
        onDispose {
            disposed.set(true)
            // Release the camera and the analyzer thread when the scanner leaves composition.
            if (cameraProviderFuture.isDone) runCatching { cameraProviderFuture.get().unbindAll() }
            scanner.close()
            cameraExecutor.shutdown()
        }
    }

    AndroidView(
        factory = { ctx ->
            val previewView = PreviewView(ctx).apply {
                scaleType = PreviewView.ScaleType.FILL_CENTER
            }

            cameraProviderFuture.addListener({
                if (disposed.get()) return@addListener
                val cameraProvider = cameraProviderFuture.get()
                val preview = Preview.Builder().build().also {
                    it.setSurfaceProvider(previewView.surfaceProvider)
                }

                val imageAnalysis = ImageAnalysis.Builder()
                    .setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST)
                    .build()

                imageAnalysis.setAnalyzer(cameraExecutor) { imageProxy ->
                    val mediaImage = imageProxy.image
                    if (mediaImage != null && !disposed.get() && !awaitingAck.get() && currentIsScanning && !currentDidRecognize) {
                        val image = InputImage.fromMediaImage(
                            mediaImage,
                            imageProxy.imageInfo.rotationDegrees
                        )
                        scanner.process(image)
                            .addOnSuccessListener { barcodes ->
                                val qr = barcodes.firstOrNull { !it.rawValue.isNullOrBlank() }?.rawValue
                                if (aidenShouldDeliverScannedQr(
                                        payload = qr,
                                        ignoredPayload = currentIgnoredPayload,
                                        isScanning = currentIsScanning,
                                        didRecognize = currentDidRecognize
                                    ) && awaitingAck.compareAndSet(false, true)
                                ) {
                                    val payload = qr ?: return@addOnSuccessListener
                                    mainExecutor.execute {
                                        if (!disposed.get()) {
                                            currentOnCodeScanned(payload)
                                        }
                                    }
                                }
                            }
                            .addOnCompleteListener {
                                imageProxy.close()
                            }
                    } else {
                        imageProxy.close()
                    }
                }

                try {
                    cameraProvider.unbindAll()
                    cameraProvider.bindToLifecycle(
                        lifecycleOwner,
                        CameraSelector.DEFAULT_BACK_CAMERA,
                        preview,
                        imageAnalysis
                    )
                } catch (_: Exception) {}
            }, mainExecutor)

            previewView
        },
        modifier = Modifier.fillMaxSize()
    )
}

@Composable
private fun ScannerViewfinderOverlay(
    isScanning: Boolean,
    didRecognize: Boolean
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val bracketColor by animateColorAsState(
        targetValue = if (didRecognize) palette.success else Color.White,
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "scanner_bracket_color"
    )
    val bracketScale by animateFloatAsState(
        targetValue = if (didRecognize && !reduceMotion) 0.92f else 1f,
        animationSpec = AidenMotion.snappy(reduceMotion),
        label = "scanner_bracket_scale"
    )
    val laserYRatio = if (reduceMotion || !isScanning || didRecognize) {
        remember { mutableFloatStateOf(AidenScannerLaserRestingRatio) }
    } else {
        rememberInfiniteTransition(label = "scanner_laser").animateFloat(
            initialValue = 0.18f,
            targetValue = 0.82f,
            animationSpec = infiniteRepeatable(
                animation = tween(1_600, easing = EaseInOutCubic),
                repeatMode = RepeatMode.Reverse
            ),
            label = "laser_y"
        )
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .clearAndSetSemantics {}
    ) {
        if (isScanning && !didRecognize) {
            val sweepColor = palette.success
            Spacer(
                modifier = Modifier
                    .fillMaxSize()
                    .drawWithCache {
                        val barWidth = size.width * 0.7f
                        val barHeight = 3.dp.toPx()
                        val glowHeight = 11.dp.toPx()
                        val barLeft = (size.width - barWidth) / 2f
                        val barRadius = CornerRadius(barHeight / 2f, barHeight / 2f)
                        val glowRadius = CornerRadius(glowHeight / 2f, glowHeight / 2f)
                        onDrawBehind {
                            val centerY = size.height * laserYRatio.value
                            drawRoundRect(
                                color = sweepColor.copy(alpha = 0.26f),
                                topLeft = Offset(barLeft, centerY - glowHeight / 2f),
                                size = Size(barWidth, glowHeight),
                                cornerRadius = glowRadius
                            )
                            drawRoundRect(
                                color = sweepColor.copy(alpha = 0.70f),
                                topLeft = Offset(barLeft, centerY - barHeight / 2f),
                                size = Size(barWidth, barHeight),
                                cornerRadius = barRadius
                            )
                        }
                    }
            )
        }

        val shadowColor = palette.scrim
        Spacer(
            modifier = Modifier
                .fillMaxSize()
                .graphicsLayer {
                    scaleX = bracketScale
                    scaleY = bracketScale
                }
                .drawWithCache {
                    val strokePx = 4.dp.toPx()
                    val inset = strokePx / 2f
                    val left = inset
                    val top = inset
                    val right = size.width - inset
                    val bottom = size.height - inset
                    val radius = 16.dp.toPx()
                    val length = 28.dp.toPx()
                    val bracketStroke = Stroke(
                        width = strokePx,
                        cap = StrokeCap.Round,
                        join = StrokeJoin.Round
                    )
                    val shadowStroke = Stroke(
                        width = strokePx + 2.dp.toPx(),
                        cap = StrokeCap.Round,
                        join = StrokeJoin.Round
                    )
                    val brackets = listOf(
                        cornerBracketPath(Offset(left, top), 1f, 1f, radius, length),
                        cornerBracketPath(Offset(right, top), -1f, 1f, radius, length),
                        cornerBracketPath(Offset(right, bottom), -1f, -1f, radius, length),
                        cornerBracketPath(Offset(left, bottom), 1f, -1f, radius, length)
                    )
                    onDrawBehind {
                        brackets.forEach {
                            drawPath(path = it, color = shadowColor.copy(alpha = 0.35f), style = shadowStroke)
                            drawPath(path = it, color = bracketColor, style = bracketStroke)
                        }
                    }
                }
        )
    }
}

/** Laser position, as a fraction of the viewfinder height, when motion is reduced. */
internal const val AidenScannerLaserRestingRatio = 0.5f

/**
 * L-shaped bracket for the viewfinder [corner] whose bend is a [radius] arc matching the
 * rounded viewfinder edge. [xDir]/[yDir] point from the corner into the box (+1 right/down, -1 left/up).
 */
private fun cornerBracketPath(corner: Offset, xDir: Float, yDir: Float, radius: Float, length: Float): Path =
    Path().apply {
        moveTo(corner.x, corner.y + yDir * length)
        lineTo(corner.x, corner.y + yDir * radius)
        arcTo(
            rect = Rect(
                left = minOf(corner.x, corner.x + xDir * radius * 2),
                top = minOf(corner.y, corner.y + yDir * radius * 2),
                right = maxOf(corner.x, corner.x + xDir * radius * 2),
                bottom = maxOf(corner.y, corner.y + yDir * radius * 2)
            ),
            startAngleDegrees = if (xDir > 0) 180f else 0f,
            sweepAngleDegrees = xDir * yDir * 90f,
            forceMoveTo = false
        )
        lineTo(corner.x + xDir * length, corner.y)
    }
