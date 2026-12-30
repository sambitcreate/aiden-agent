package sbtbiswas.AidenOnTheGo.features.chat

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Description
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.models.AidenAgentStep
import sbtbiswas.AidenOnTheGo.models.AidenAgentStepStatus
import sbtbiswas.AidenOnTheGo.models.AidenGenerationTimeline
import sbtbiswas.AidenOnTheGo.models.AidenProducedFile
import sbtbiswas.AidenOnTheGo.models.AidenWorkspaceFileDocument
import sbtbiswas.AidenOnTheGo.models.AidenWorkspaceFileLink
import sbtbiswas.AidenOnTheGo.features.remote.AidenHtmlPreviewTheme
import sbtbiswas.AidenOnTheGo.features.remote.AidenSandboxedHtmlView
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAnimatedFullScreenModal
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonBlock
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTonalButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenModalDismiss
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import java.util.Locale

/**
 * Safe HTML workspace file detection for written/edited tool, timeline and run-change items,
 * plus the reusable tappable "File written" row and its sandboxed preview (iOS parity for
 * tappable produced-file rows).
 */
object AidenHtmlFileLink {
    const val MAX_RELATIVE_PATH_LENGTH = 240
    const val MAX_PATH_DEPTH = 21
    const val MAX_REFERENCE_BYTES = 4_096
    private val HTML_EXTENSIONS = setOf("html", "htm")
    private val DRIVE_PREFIX = Regex("^[A-Za-z]:/")

    /**
     * Returns the normalized workspace-relative path when [raw] names a safe `.html` or
     * `.htm` file, or null for traversal (`..`), absolute/home/drive paths, backslashes,
     * control characters, queries/fragments, malformed percent escapes, or other extensions.
     */
    fun validatedHtmlPath(raw: String): String? {
        if (raw.isEmpty() || raw.toByteArray(Charsets.UTF_8).size > MAX_REFERENCE_BYTES) return null
        if (raw.any { it.code < 32 || it.code == 127 }) return null
        val decoded = try {
            if (raw.contains('%')) java.net.URLDecoder.decode(raw.replace("+", "%2B"), "UTF-8") else raw
        } catch (_: Exception) {
            return null
        }
        if (decoded.isEmpty() || decoded.codePointCount(0, decoded.length) > MAX_RELATIVE_PATH_LENGTH) return null
        if (decoded.any { it.code < 32 || it.code == 127 || it in "\\?#:" }) return null
        val path = if (decoded.startsWith("./")) decoded.drop(2) else decoded
        if (path.isEmpty() || path.startsWith("/") || path.startsWith("~") || path.startsWith("./")) return null
        if (DRIVE_PREFIX.containsMatchIn(path)) return null
        val parts = path.split("/")
        if (parts.size > MAX_PATH_DEPTH) return null
        if (parts.any { it.isEmpty() || it == "." || it == ".." }) return null
        val fileName = parts.last()
        val dot = fileName.lastIndexOf('.')
        if (dot <= 0 || dot == fileName.lastIndex) return null
        if (fileName.substring(dot + 1).lowercase(Locale.ROOT) !in HTML_EXTENSIONS) return null
        return path
    }

    fun isHtmlPath(raw: String): Boolean = validatedHtmlPath(raw) != null

    /** A `./relative` reference the workspace link route accepts, percent-encoded when needed. */
    fun reference(path: String): String? {
        val validated = validatedHtmlPath(path) ?: return null
        val encoded = buildString {
            for (byte in validated.toByteArray(Charsets.UTF_8)) {
                val value = byte.toInt() and 0xFF
                val char = value.toChar()
                if (char in 'a'..'z' || char in 'A'..'Z' || char in '0'..'9' || char in "-._~/") {
                    append(char)
                } else {
                    append('%')
                    append(HEX[value ushr 4])
                    append(HEX[value and 0x0F])
                }
            }
        }
        val raw = "./$encoded"
        if (raw.toByteArray(Charsets.UTF_8).size > MAX_REFERENCE_BYTES) return null
        return raw.takeIf { AidenWorkspaceFileLink.path(it) == validated }
    }

    fun fileName(path: String): String = path.substringAfterLast('/')

    fun operationFor(step: AidenAgentStep): String =
        step.producedFile?.operation ?: if (step.toolName == "write_file") "written" else "edited"

    /** Detects a written/edited HTML file carried by a produced-file record. */
    fun fromProducedFile(file: AidenProducedFile?, toolName: String? = null): String? {
        if (file == null) return null
        if (file.operation != "written" && file.operation != "edited") return null
        if (toolName != null && !file.isValid(toolName)) return null
        if (file.bytes !in 0L..1_000_000_000L) return null
        return validatedHtmlPath(file.relativePath)
    }

    /** Detects a completed `write_file` / `edit_file` tool step that produced an HTML file. */
    fun fromStep(step: AidenAgentStep?): String? {
        if (step == null || step.kind != AidenAgentStep.Kind.TOOL || step.status != AidenAgentStepStatus.COMPLETED) {
            return null
        }
        val tool = step.toolName
        if (tool != "write_file" && tool != "edit_file") return null
        val produced = step.producedFile
        if (produced != null) {
            if (!produced.isValid(tool)) return null
            return validatedHtmlPath(produced.relativePath)
        }
        return validatedHtmlPath(step.target?.trim().orEmpty())
    }

    /** HTML files written or edited by a timeline, in first-touched order, once per path. */
    fun fromTimeline(timeline: AidenGenerationTimeline?): List<String> =
        timeline?.steps.orEmpty().mapNotNull(::fromStep).distinct()

    /** Detects an HTML file among a run's changed-file rows. */
    fun fromRunChange(file: AidenRunChangedFile?): String? = file?.let { validatedHtmlPath(it.path) }

    /** HTML files edited by a run, in first-touched order, once per path. */
    fun fromRunChanges(changes: AidenRunChanges?): List<String> =
        changes?.files.orEmpty().mapNotNull(::fromRunChange).distinct()

    private const val HEX = "0123456789ABCDEF"
}

/** A tappable "File written · report.html" row that opens the sandboxed preview from [loadHtml]. */
@Composable
fun AidenHtmlFileWrittenRow(
    step: AidenAgentStep,
    loadHtml: suspend (String) -> AidenWorkspaceFileDocument?,
    modifier: Modifier = Modifier
) {
    val path = AidenHtmlFileLink.fromStep(step) ?: return
    AidenHtmlFileWrittenRowWithPreview(
        relativePath = path,
        operation = AidenHtmlFileLink.operationFor(step),
        modifier = modifier,
        loadHtml = loadHtml
    )
}

/** A tappable "File written · report.html" row whose tap runs [onOpenHtml] with the safe path. */
@Composable
fun AidenHtmlFileWrittenRow(
    step: AidenAgentStep,
    onOpenHtml: (String) -> Unit,
    modifier: Modifier = Modifier
) {
    val path = AidenHtmlFileLink.fromStep(step) ?: return
    AidenHtmlFileWrittenRowContent(
        relativePath = path,
        operation = AidenHtmlFileLink.operationFor(step),
        modifier = modifier,
        onClick = { onOpenHtml(path) }
    )
}

/** A produced-file row that opens the sandboxed preview from [loadHtml]. */
@Composable
fun AidenHtmlFileWrittenRow(
    file: AidenProducedFile,
    toolName: String?,
    loadHtml: suspend (String) -> AidenWorkspaceFileDocument?,
    modifier: Modifier = Modifier
) {
    val path = AidenHtmlFileLink.fromProducedFile(file, toolName) ?: return
    AidenHtmlFileWrittenRowWithPreview(
        relativePath = path,
        operation = file.operation,
        modifier = modifier,
        loadHtml = loadHtml
    )
}

/** A produced-file row whose tap runs [onOpenHtml] with the safe path. */
@Composable
fun AidenHtmlFileWrittenRow(
    file: AidenProducedFile,
    toolName: String?,
    onOpenHtml: (String) -> Unit,
    modifier: Modifier = Modifier
) {
    val path = AidenHtmlFileLink.fromProducedFile(file, toolName) ?: return
    AidenHtmlFileWrittenRowContent(
        relativePath = path,
        operation = file.operation,
        modifier = modifier,
        onClick = { onOpenHtml(path) }
    )
}

/** A run-change row whose tap runs [onOpenHtml] with the safe HTML path. */
@Composable
fun AidenHtmlFileWrittenRow(
    change: AidenRunChangedFile,
    onOpenHtml: (String) -> Unit,
    modifier: Modifier = Modifier
) {
    val path = AidenHtmlFileLink.fromRunChange(change) ?: return
    AidenHtmlFileWrittenRowContent(
        relativePath = path,
        operation = "edited",
        modifier = modifier,
        onClick = { onOpenHtml(path) }
    )
}

@Composable
private fun AidenHtmlFileWrittenRowWithPreview(
    relativePath: String,
    operation: String,
    modifier: Modifier,
    loadHtml: suspend (String) -> AidenWorkspaceFileDocument?
) {
    var previewOpen by remember(relativePath) { mutableStateOf(false) }
    if (previewOpen) {
        AidenHtmlFilePreviewDialog(
            path = relativePath,
            loadHtml = loadHtml,
            onDismiss = { previewOpen = false }
        )
    }
    AidenHtmlFileWrittenRowContent(
        relativePath = relativePath,
        operation = operation,
        modifier = modifier,
        onClick = { previewOpen = true }
    )
}

@Composable
private fun AidenHtmlFileWrittenRowContent(
    relativePath: String,
    operation: String,
    modifier: Modifier,
    onClick: () -> Unit
) {
    val palette = AidenTheme.palette
    val name = AidenHtmlFileLink.fileName(relativePath)
    val spoken = stringResource(R.string.html_file_written_accessible, operation, relativePath)
    val openHint = stringResource(R.string.html_file_open_hint)
    val ink = palette.accentText
    Row(
        modifier = modifier
            .fillMaxWidth()
            .heightIn(min = AidenUi.MinimumTouchTarget)
            .clickable(role = Role.Button, onClickLabel = openHint, onClick = onClick)
            .clearAndSetSemantics {
                contentDescription = spoken
                role = Role.Button
                onClick(label = openHint) { onClick(); true }
            }
            .padding(horizontal = 6.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp)
    ) {
        Icon(
            Icons.Default.Description,
            contentDescription = null,
            tint = ink,
            modifier = Modifier.size(16.dp)
        )
        Text(
            text = stringResource(R.string.chat_timeline_file, operation, name),
            style = MaterialTheme.typography.labelSmall,
            fontWeight = FontWeight.SemiBold,
            color = ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f)
        )
    }
}

private sealed interface AidenHtmlFilePreviewContent {
    data object Loading : AidenHtmlFilePreviewContent
    data class Failed(val truncated: Boolean) : AidenHtmlFilePreviewContent
    data class Document(val displayPath: String, val html: String) : AidenHtmlFilePreviewContent
}

/**
 * The sandboxed HTML preview dialog: the workspace file is read with [loadHtml] and drawn in
 * [AidenSandboxedHtmlView] with scripts off, no network, no base URL and no navigation or storage.
 */
@Composable
fun AidenHtmlFilePreviewDialog(
    path: String,
    loadHtml: suspend (String) -> AidenWorkspaceFileDocument?,
    onDismiss: () -> Unit
) {
    val palette = AidenTheme.palette
    val appearance = AidenTheme.config
    val themeCss = remember(palette, appearance.preset, appearance.fontSize) {
        AidenHtmlPreviewTheme.css(
            palette = palette,
            dark = palette.isDark,
            bodySize = 16f * appearance.fontSize.scaleFactor
        )
    }
    val reference = remember(path) { AidenHtmlFileLink.reference(path) }
    val loadingLabel = stringResource(R.string.html_file_preview_loading)
    val failedLabel = stringResource(R.string.html_file_preview_failed)
    val tooLargeLabel = stringResource(R.string.html_file_preview_too_large)
    var content by remember(path) { mutableStateOf<AidenHtmlFilePreviewContent>(AidenHtmlFilePreviewContent.Loading) }
    var attempt by remember(path) { mutableIntStateOf(0) }

    LaunchedEffect(path, attempt) {
        content = AidenHtmlFilePreviewContent.Loading
        val loaded = try {
            reference?.let { loadHtml(it) }
        } catch (error: CancellationException) {
            throw error
        } catch (_: Exception) {
            null
        }
        content = when {
            loaded == null -> AidenHtmlFilePreviewContent.Failed(truncated = false)
            loaded.truncated -> AidenHtmlFilePreviewContent.Failed(truncated = true)
            else -> AidenHtmlFilePreviewContent.Document(
                displayPath = loaded.displayPath.takeIf { it.isNotBlank() } ?: path,
                html = loaded.content
            )
        }
    }

    val reduceMotion = aidenReduceMotion()

    AidenAnimatedFullScreenModal(onDismissRequest = onDismiss) {
        val dismissModal = LocalAidenModalDismiss.current ?: onDismiss
        Surface(
            color = palette.canvas,
            contentColor = palette.foreground,
            modifier = Modifier.fillMaxSize()
        ) {
            Column(Modifier.fillMaxSize().systemBarsPadding()) {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 4.dp),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text(
                        text = when (val current = content) {
                            is AidenHtmlFilePreviewContent.Document -> current.displayPath
                            else -> path.ifBlank { stringResource(R.string.html_file_preview_title) }
                        },
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                        color = palette.foreground,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f).padding(horizontal = 8.dp)
                    )
                    IconButton(
                        onClick = dismissModal,
                        modifier = Modifier.size(AidenUi.MinimumTouchTarget)
                    ) {
                        Icon(
                            Icons.Default.Close,
                            contentDescription = stringResource(R.string.action_close),
                            tint = palette.foreground
                        )
                    }
                }
                AnimatedContent(
                    targetState = content,
                    contentKey = { state ->
                        when (state) {
                            is AidenHtmlFilePreviewContent.Loading -> "loading"
                            is AidenHtmlFilePreviewContent.Failed -> "failed-${state.truncated}"
                            is AidenHtmlFilePreviewContent.Document -> "document"
                        }
                    },
                    transitionSpec = {
                        fadeIn(AidenMotion.nonSpatial(reduceMotion)) togetherWith
                            fadeOut(AidenMotion.nonSpatial(reduceMotion))
                    },
                    label = "html_file_preview_content",
                    modifier = Modifier.weight(1f).fillMaxWidth()
                ) { current ->
                    when (current) {
                        is AidenHtmlFilePreviewContent.Loading -> Column(
                            modifier = Modifier
                                .fillMaxSize()
                                .padding(16.dp)
                                .clearAndSetSemantics { contentDescription = loadingLabel },
                            verticalArrangement = Arrangement.spacedBy(10.dp)
                        ) {
                            AidenSkeletonBlock(width = 220.dp, height = 14.dp, animate = !reduceMotion)
                            AidenSkeletonBlock(width = null, height = 120.dp, shape = MaterialTheme.shapes.medium, animate = !reduceMotion)
                            AidenSkeletonBlock(width = null, height = 14.dp, animate = !reduceMotion)
                        }
                        is AidenHtmlFilePreviewContent.Failed -> Column(
                            modifier = Modifier.fillMaxSize().padding(24.dp),
                            verticalArrangement = Arrangement.spacedBy(14.dp, Alignment.CenterVertically),
                            horizontalAlignment = Alignment.CenterHorizontally
                        ) {
                            Text(
                                text = if (current.truncated) tooLargeLabel else failedLabel,
                                style = MaterialTheme.typography.bodyMedium,
                                color = palette.dangerText,
                                modifier = Modifier.clearAndSetSemantics { contentDescription = if (current.truncated) tooLargeLabel else failedLabel }
                            )
                            if (!current.truncated) {
                                AidenTonalButton(
                                    text = stringResource(R.string.action_retry),
                                    onClick = { attempt += 1 },
                                    modifier = Modifier.heightIn(min = AidenUi.MinimumTouchTarget)
                                )
                            }
                        }
                        is AidenHtmlFilePreviewContent.Document -> key(current.html) {
                            AidenSandboxedHtmlView(
                                html = current.html,
                                allowsScripts = false,
                                themeCSS = themeCss,
                                reloadKey = attempt,
                                onFailure = { content = AidenHtmlFilePreviewContent.Failed(truncated = false) },
                                modifier = Modifier.fillMaxSize()
                            )
                        }
                    }
                }
            }
        }
    }
}

