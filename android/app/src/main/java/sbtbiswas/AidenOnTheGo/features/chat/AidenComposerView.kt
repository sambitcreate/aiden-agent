package sbtbiswas.AidenOnTheGo.features.chat

import android.Manifest
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.net.Uri
import androidx.compose.animation.*
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.focusable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.indication
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material.icons.outlined.Mic
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.SubcomposeLayout
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.disabled
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.core.content.ContextCompat
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import kotlin.math.abs
import androidx.compose.ui.res.stringResource
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.shared.AidenModelRoute
import sbtbiswas.AidenOnTheGo.features.shared.AidenProviderIcon
import sbtbiswas.AidenOnTheGo.models.*
import sbtbiswas.AidenOnTheGo.ui.theme.AidenGroupOrientation
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenGroupItemShape
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress
import androidx.annotation.StringRes

/**
 * 1:1 Parity iOS Glass Composer for Aiden On-The-Go.
 * Encapsulates multi-line auto-expanding text field, spring-revealed attachment strip and
 * banners, the model/thinking pill and sheet, the harmonic voice waveform, and the
 * circle-to-squircle morphing send/stop action.
 */
@Composable
fun AidenComposerView(
    draft: String,
    onDraftChange: (String) -> Unit,
    onSend: () -> Unit,
    onStop: () -> Unit,
    canSend: Boolean,
    isStreaming: Boolean,
    isVoiceListening: Boolean,
    onToggleVoice: () -> Unit,
    modifier: Modifier = Modifier,
    canStop: Boolean = true,
    showsRunInputOptions: Boolean = false,
    canSubmitRunInput: Boolean = false,
    onSubmitRunInput: (AidenStreamInputMode) -> Unit = {},
    runInputMode: AidenStreamInputMode = AidenRunInputPresentation.defaultMode,
    onRunInputModeChange: (AidenStreamInputMode) -> Unit = {},
    runInputReceipt: String? = null,
    isVoiceBusy: Boolean = false,
    pendingAttachments: List<AidenComposerPendingAttachment> = emptyList(),
    onRemoveAttachment: (AidenComposerPendingAttachment) -> Unit = {},
    uploadProgress: AidenUploadProgress? = null,
    onCancelUpload: () -> Unit = {},
    onAddImage: () -> Unit = {},
    onAddFile: () -> Unit = {},
    selectedSkill: AidenRemoteSkillCatalogEntry? = null,
    onClearSkill: () -> Unit = {},
    composerSuggestions: List<AidenComposerSuggestion> = emptyList(),
    onSelectSuggestion: (AidenComposerSuggestion) -> Unit = {},
    selectedProvider: AidenProvider? = null,
    selectedModel: AidenModel? = null,
    selectedThinkingLevel: String? = null,
    availableProviders: List<AidenProvider> = emptyList(),
    onSelectModel: ((AidenProvider, AidenModel, String?) -> Unit)? = null,
    defaultModelRoute: AidenModelRoute? = null,
    recentModelRoutes: List<AidenModelRoute> = emptyList(),
    placeholder: String = stringResource(R.string.chat_composer_placeholder),
    isReadOnly: Boolean = false,
    voiceErrorMessage: String? = null,
    voiceController: ComposerVoiceInputController? = null,
    levelHistory: List<Float>? = null,
    attachmentProgressById: Map<String, AidenAttachmentUploadState> = emptyMap(),
    attachmentThumbnailLoader: (suspend (AidenComposerPendingAttachment) -> ByteArray?)? = null,
    onRetryAttachment: (AidenComposerPendingAttachment) -> Unit = {},
    onPreviewAttachment: (AidenComposerPendingAttachment) -> Unit = {},
    onAddPhotoUris: ((List<Uri>) -> Unit)? = null,
    onCameraPhotoCaptured: ((AidenCapturedPhoto) -> Unit)? = null,
    onCancelVoice: (() -> Unit)? = null,
    modelSlot: (@Composable () -> Unit)? = null
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val context = LocalContext.current
    val haptics = LocalAidenHaptics.current
    val composerScope = rememberCoroutineScope()
    val meterHistoryFlow: StateFlow<List<Float>> = voiceController?.levelHistory ?: ComposerVoiceMeterBus.levels
    var isFieldFocused by remember { mutableStateOf(false) }
    var showModelMenu by remember { mutableStateOf(false) }
    var showAttachmentMenu by remember { mutableStateOf(false) }
    var showQuickPhotos by remember { mutableStateOf(false) }
    var showCamera by remember { mutableStateOf(false) }
    var isHoldingToTalk by remember { mutableStateOf(false) }
    var previewAttachment by remember { mutableStateOf<AidenComposerPendingAttachment?>(null) }
    var previewBitmap by remember { mutableStateOf<Bitmap?>(null) }
    LaunchedEffect(isVoiceListening, isVoiceBusy) {
        if (!isVoiceListening && !isVoiceBusy) isHoldingToTalk = false
    }
    val surfaceColor by animateColorAsState(
        targetValue = if (isFieldFocused) MaterialTheme.colorScheme.surfaceContainer else MaterialTheme.colorScheme.surfaceContainerLow,
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "composer_surface"
    )

    Surface(
        modifier = modifier
            .fillMaxWidth()
            .padding(horizontal = AidenUi.ScreenGutter, vertical = 8.dp)
            .shadow(
                elevation = if (isFieldFocused) 6.dp else 4.dp,
                shape = RoundedCornerShape(AidenUi.ComposerRadius),
                ambientColor = Color.Black.copy(alpha = 0.08f),
                spotColor = Color.Black.copy(alpha = 0.08f)
        ),
        shape = RoundedCornerShape(AidenUi.ComposerRadius),
        color = surfaceColor
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(start = 8.dp, end = 8.dp, top = 10.dp, bottom = 4.dp)
        ) {
            // 0. The bar while attachments go to the Mac, with a Stop.
            AidenComposerReveal(value = uploadProgress) { progress ->
                AidenUploadProgressRow(progress = progress, onCancel = onCancelUpload)
            }

            // 0b. Quick photo strip (long-press + or the tray entry).
            AidenComposerReveal(value = if (showQuickPhotos) Unit else null) {
                AidenQuickPhotoStrip(
                    onPickPhoto = { uri ->
                        showQuickPhotos = false
                        val sink = onAddPhotoUris
                        if (sink != null) sink(listOf(uri)) else onAddImage()
                    },
                    onOpenCamera = {
                        showQuickPhotos = false
                        showCamera = true
                    },
                    onOpenLibrary = {
                        showQuickPhotos = false
                        onAddImage()
                    },
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(bottom = 8.dp)
                )
            }

            // 1. Pending Attachments Carousel
            AidenComposerReveal(value = pendingAttachments.takeIf { it.isNotEmpty() }) { attachments ->
                LazyRow(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(bottom = 8.dp)
                ) {
                    items(attachments, key = { it.id }) { attachment ->
                        AidenPendingAttachmentCard(
                            attachment = attachment,
                            uploadState = attachmentProgressById[attachment.id]
                                ?: AidenAttachmentUploadState.Ready,
                            palette = palette,
                            thumbnailLoader = attachmentThumbnailLoader,
                            onRemove = {
                                AidenPendingAttachmentThumbnails.evict(attachment.id)
                                onRemoveAttachment(attachment)
                            },
                            onRetry = { onRetryAttachment(attachment) },
                            onPreview = { bitmap ->
                                if (attachment.isImage && bitmap != null) {
                                    previewAttachment = attachment
                                    previewBitmap = bitmap
                                } else {
                                    onPreviewAttachment(attachment)
                                }
                            },
                            modifier = Modifier.animateItem(
                                fadeInSpec = if (reduceMotion) null else AidenMotion.short(),
                                placementSpec = if (reduceMotion) null else AidenMotion.spatialExpressiveSpring(),
                                fadeOutSpec = if (reduceMotion) null else AidenMotion.short()
                            )
                        )
                    }
                }
            }

            // 2. Selected-skill chip: the palette selection rides the send as
            // an opaque lease the Mac redeems; removing it keeps the draft.
            AidenComposerReveal(value = selectedSkill) { skill ->
                val removeSkillLabel = stringResource(R.string.chat_composer_remove_skill, skill.name)
                Surface(
                    color = palette.secondary.copy(alpha = 0.12f),
                    shape = CircleShape,
                    modifier = Modifier.padding(bottom = 6.dp)
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier.padding(start = 10.dp, top = 6.dp, bottom = 6.dp, end = 4.dp)
                    ) {
                        Icon(
                            imageVector = Icons.Default.Code,
                            contentDescription = null,
                            tint = palette.secondary,
                            modifier = Modifier.size(13.dp)
                        )
                        Spacer(modifier = Modifier.width(6.dp))
                        Text(
                            text = "/${skill.name}",
                            style = MaterialTheme.typography.labelMedium,
                            fontWeight = FontWeight.Medium,
                            color = palette.secondary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                        IconButton(
                            onClick = onClearSkill,
                            modifier = Modifier
                                .size(AidenUi.MinimumTouchTarget)
                                .semantics { contentDescription = removeSkillLabel }
                        ) {
                            Icon(
                                imageVector = Icons.Default.Close,
                                contentDescription = null,
                                tint = palette.secondary,
                                modifier = Modifier.size(14.dp)
                            )
                        }
                    }
                }
            }

            // 3. `/` and `@` suggestion palette — bounded rows above the field.
            AidenComposerReveal(value = composerSuggestions.takeIf { it.isNotEmpty() }) { suggestions ->
                AidenComposerSuggestionList(
                    suggestions = suggestions,
                    palette = palette,
                    onSelect = onSelectSuggestion,
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(bottom = 6.dp)
                )
            }

            // 4. Multiline Auto-Expanding Text Field
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = AidenComposerMetrics.FieldMinHeight)
                    .padding(horizontal = 8.dp, vertical = 4.dp),
                contentAlignment = Alignment.TopStart
            ) {
                if (draft.isEmpty() && !isVoiceListening) {
                    Text(
                        text = placeholder,
                        style = MaterialTheme.typography.bodyLarge,
                        color = palette.secondary
                    )
                }
                BasicTextField(
                    value = draft,
                    onValueChange = onDraftChange,
                    readOnly = isReadOnly || isVoiceBusy,
                    textStyle = MaterialTheme.typography.bodyLarge.copy(
                        color = palette.foreground,
                        fontSize = 16.sp,
                        lineHeight = 24.sp
                    ),
                    cursorBrush = SolidColor(palette.accent),
                    keyboardOptions = KeyboardOptions(
                        capitalization = KeyboardCapitalization.Sentences,
                        imeAction = if (canSend && !isStreaming) ImeAction.Send else ImeAction.Default
                    ),
                    keyboardActions = KeyboardActions(
                        onSend = { if (canSend && !isStreaming) onSend() }
                    ),
                    maxLines = 6,
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(min = 34.dp)
                        .onFocusChanged { isFieldFocused = it.isFocused }
                )
            }

            // 3. Bottom Controls Row — full 44dp hit targets with crisp inset visual controls
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.fillMaxWidth()
            ) {
                // iOS parity: tap offers images, camera and files; touch and hold opens the quick photo strip.
                val attachEnabled = !isReadOnly && !isStreaming && pendingAttachments.size < 10
                Box {
                    val attachInteraction = remember { MutableInteractionSource() }
                    val attachFocused by attachInteraction.collectIsFocusedAsState()
                    val attachPressed by attachInteraction.collectIsPressedAsState()
                    val attachRotation by animateFloatAsState(
                        targetValue = if (showAttachmentMenu) 45f else 0f,
                        animationSpec = AidenMotion.spatial(reduceMotion),
                        label = "composer_attach_rotation"
                    )
                    val attachFill by animateColorAsState(
                        targetValue = if (attachPressed || showAttachmentMenu || showQuickPhotos) {
                            palette.foreground.copy(alpha = 0.08f)
                        } else {
                            Color.Transparent
                        },
                        animationSpec = AidenMotion.nonSpatial(reduceMotion),
                        label = "composer_attach_fill"
                    )
                    val attachLabel = stringResource(R.string.chat_composer_add_attachment)
                    val quickPhotoHint = stringResource(R.string.composer_parity_add_attachment_hint)
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .size(AidenComposerMetrics.TouchTarget)
                            .combinedClickable(
                                interactionSource = attachInteraction,
                                indication = null,
                                enabled = attachEnabled,
                                role = Role.Button,
                                onLongClickLabel = quickPhotoHint,
                                onLongClick = {
                                    showAttachmentMenu = false
                                    showQuickPhotos = !showQuickPhotos
                                    haptics.selection()
                                },
                                onClick = {
                                    showQuickPhotos = false
                                    showAttachmentMenu = true
                                }
                            )
                            .semantics { contentDescription = attachLabel }
                    ) {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .size(AidenComposerMetrics.ActionVisualSize)
                                .tactilePress(attachInteraction)
                                .clip(CircleShape)
                                .background(attachFill)
                                .indication(attachInteraction, ripple(bounded = true))
                                .then(
                                    if (attachFocused) Modifier.border(BorderStroke(2.dp, palette.focusRing), CircleShape)
                                    else Modifier
                                )
                        ) {
                            Icon(
                                imageVector = Icons.Default.Add,
                                contentDescription = null,
                                tint = if (attachEnabled) palette.foreground else palette.secondary.copy(alpha = 0.4f),
                                modifier = Modifier
                                    .size(20.dp)
                                    .graphicsLayer { rotationZ = attachRotation }
                            )
                        }
                    }

                    DropdownMenu(
                        expanded = showAttachmentMenu,
                        onDismissRequest = { showAttachmentMenu = false },
                        shape = MaterialTheme.shapes.large,
                        containerColor = MaterialTheme.colorScheme.surfaceContainer
                    ) {
                        DropdownMenuItem(
                            text = { Text(stringResource(R.string.chat_composer_photo_library)) },
                            leadingIcon = {
                                Icon(
                                    Icons.Default.PhotoLibrary,
                                    contentDescription = null,
                                    tint = palette.foreground
                                )
                            },
                            onClick = {
                                showAttachmentMenu = false
                                onAddImage()
                            }
                        )
                        DropdownMenuItem(
                            text = { Text(stringResource(R.string.composer_parity_camera)) },
                            leadingIcon = {
                                Icon(
                                    Icons.Default.PhotoCamera,
                                    contentDescription = null,
                                    tint = palette.foreground
                                )
                            },
                            onClick = {
                                showAttachmentMenu = false
                                showQuickPhotos = false
                                showCamera = true
                            }
                        )
                        DropdownMenuItem(
                            text = { Text(stringResource(R.string.chat_composer_choose_file)) },
                            leadingIcon = {
                                Icon(
                                    Icons.Default.Description,
                                    contentDescription = null,
                                    tint = palette.foreground
                                )
                            },
                            onClick = {
                                showAttachmentMenu = false
                                onAddFile()
                            }
                        )
                    }
                }

                Spacer(modifier = Modifier.width(2.dp))

                // Inline Agent Slider slot or Model & Thinking Selector Pill.
                // Both take the flexible space and shorten first, so the mic,
                // the busy Queue/Steer pill and Stop always keep their width.
                if (modelSlot != null) {
                    Box(
                        contentAlignment = Alignment.CenterStart,
                        modifier = Modifier
                            .weight(1f)
                            .padding(end = 4.dp)
                    ) {
                        modelSlot()
                    }
                } else if (availableProviders.isNotEmpty() && onSelectModel != null) {
                    Box(
                        contentAlignment = Alignment.CenterStart,
                        modifier = Modifier
                            .weight(1f)
                            .padding(end = 4.dp)
                    ) {
                        val pickerInteraction = remember { MutableInteractionSource() }
                        val pickerFocused by pickerInteraction.collectIsFocusedAsState()
                        val pickerShape = CircleShape
                        Box(
                            contentAlignment = Alignment.CenterStart,
                            modifier = Modifier
                                .heightIn(min = AidenComposerMetrics.TouchTarget)
                                .widthIn(min = AidenUi.MinimumTouchTarget)
                                .clickable(
                                    interactionSource = pickerInteraction,
                                    indication = null,
                                    role = Role.Button,
                                    onClick = { showModelMenu = true }
                                )
                                .semantics { role = Role.Button }
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                modifier = Modifier
                                    .heightIn(min = AidenComposerMetrics.ChipVisualHeight)
                                    .tactilePress(pickerInteraction)
                                    .clip(pickerShape)
                                    .background(palette.foreground.copy(alpha = 0.06f))
                                    .indication(pickerInteraction, ripple(bounded = true))
                                    .then(
                                        if (pickerFocused) Modifier.border(BorderStroke(2.dp, palette.focusRing), pickerShape)
                                        else Modifier
                                    )
                                    .padding(start = 10.dp, end = 8.dp, top = 6.dp, bottom = 6.dp)
                            ) {
                                if (selectedProvider != null) {
                                    AidenProviderIcon(
                                        providerId = selectedProvider.id,
                                        providerLabel = selectedProvider.label,
                                        modelId = selectedModel?.id,
                                        artwork = selectedProvider.artwork,
                                        size = 16.dp,
                                        modifier = Modifier.clearAndSetSemantics {}
                                    )
                                    Spacer(modifier = Modifier.width(6.dp))
                                }
                                // Drop " · Level" before ellipsizing the model name when narrow,
                                // keeping the provider icon and chevron visible.
                                val modelDisplayLabel = selectedModel?.label ?: stringResource(R.string.model_picker_default)
                                val thinkingDisplayLabel = selectedThinkingLevel
                                    ?.takeIf { selectedModel == null || !selectedModel.thinkingLevels.isNullOrEmpty() }
                                    ?.let { level ->
                                        selectedModel?.thinkingLabel(level)
                                            ?: level.replaceFirstChar { it.uppercase() }
                                    }
                                AidenComposerModelChipText(
                                    modelLabel = modelDisplayLabel,
                                    levelLabel = thinkingDisplayLabel,
                                    modelColor = palette.secondary,
                                    levelColor = palette.secondary.copy(alpha = 0.8f),
                                    modifier = Modifier.weight(1f, fill = false)
                                )
                                Spacer(modifier = Modifier.width(2.dp))
                                Icon(
                                    imageVector = Icons.Default.KeyboardArrowDown,
                                    contentDescription = stringResource(R.string.model_picker_select),
                                    tint = palette.secondary,
                                    modifier = Modifier.size(15.dp)
                                )
                            }
                        }

                        if (showModelMenu) {
                            AidenComposerModelSheet(
                                availableProviders = availableProviders,
                                selectedProvider = selectedProvider,
                                selectedModel = selectedModel,
                                selectedThinkingLevel = selectedThinkingLevel,
                                onSelectModel = onSelectModel,
                                onDismiss = { showModelMenu = false },
                                defaultRoute = defaultModelRoute,
                                recentRoutes = recentModelRoutes
                            )
                        }
                    }
                } else {
                    Spacer(modifier = Modifier.weight(1f))
                }

                // Voice Mic / Waveform Button. A tap toggles dictation, a hold dictates
                // until release, and dragging left cancels. Dictation is off while a
                // response streams, so the busy Queue/Steer pill takes its place (a
                // dictation already running keeps its stop control).
                val showsBusyPill = isStreaming && showsRunInputOptions
                if (!showsBusyPill || isVoiceListening) {
                    if (isHoldingToTalk) {
                        Text(
                            text = stringResource(R.string.composer_parity_voice_slide_to_cancel),
                            style = MaterialTheme.typography.labelSmall,
                            color = palette.secondary,
                            maxLines = 1
                        )
                        Spacer(modifier = Modifier.width(4.dp))
                    }
                    if (isVoiceListening) {
                        AidenComposerListeningMeter(
                            levelsFlow = meterHistoryFlow,
                            providedLevels = levelHistory,
                            modifier = Modifier.padding(end = 2.dp)
                        )
                        Spacer(modifier = Modifier.width(2.dp))
                    }
                    val voiceBaseEnabled = !isReadOnly && !isStreaming && (!isVoiceBusy || isVoiceListening)
                    AidenHoldToTalkMicButton(
                        isListening = isVoiceListening,
                        reduceMotion = reduceMotion,
                        enabled = voiceBaseEnabled || isHoldingToTalk,
                        palette = palette,
                        onTap = onToggleVoice,
                        onHoldBegan = {
                            val hasMicPermission = ContextCompat.checkSelfPermission(
                                context,
                                Manifest.permission.RECORD_AUDIO
                            ) == PackageManager.PERMISSION_GRANTED
                            if (hasMicPermission) {
                                val controller = voiceController ?: ComposerVoiceMeterBus.activeController()
                                controller?.beginHoldToTalk()
                                if (!isVoiceListening && !isVoiceBusy) onToggleVoice()
                            } else if (!isVoiceListening && !isVoiceBusy) {
                                onToggleVoice()
                            }
                        },
                        onHoldEnded = {
                            val controller = voiceController ?: ComposerVoiceMeterBus.activeController()
                            if (controller != null) controller.endHoldToTalk() else onToggleVoice()
                        },
                        onSlideCancel = {
                            val controller = voiceController ?: ComposerVoiceMeterBus.activeController()
                            if (controller != null) controller.cancelDiscardingRecording() else onCancelVoice?.invoke()
                        },
                        onHoldingChanged = { isHoldingToTalk = it }
                    )

                    Spacer(modifier = Modifier.width(2.dp))
                }

                // Busy composer: negotiated servers get one Queue/Steer split
                // button next to its own Stop control; older servers keep the
                // single morphing button.
                if (showsBusyPill) {
                    val canSubmitNow = canSubmitRunInput && !isReadOnly && draft.isNotBlank()
                    AidenRunInputSplitButton(
                        mode = runInputMode,
                        canSubmit = canSubmitNow,
                        canChooseMode = !isReadOnly,
                        onSubmit = { onSubmitRunInput(runInputMode) },
                        onPickMode = { mode ->
                            // Picking a mode sends the draft in that mode; with
                            // nothing to send it only switches.
                            onRunInputModeChange(mode)
                            if (canSubmitNow) onSubmitRunInput(mode)
                        }
                    )
                    Spacer(modifier = Modifier.width(4.dp))
                    AidenComposerMorphingAction(
                        state = AidenComposerActionState.BUSY,
                        containerColor = palette.danger.copy(alpha = 0.15f),
                        onClick = onStop,
                        enabled = canStop && !isReadOnly
                    ) {
                        Icon(
                            imageVector = Icons.Default.Stop,
                            contentDescription = stringResource(R.string.chat_composer_stop_generation),
                            tint = palette.dangerText,
                            modifier = Modifier.size(16.dp)
                        )
                    }
                } else {
                    // Morphing Send / Stop action: a circle while it waits to
                    // send, a squircle while it stops the running response.
                    AidenComposerMorphingAction(
                        state = aidenComposerSendActionState(isStreaming, canSend),
                        containerColor = when {
                            isStreaming -> palette.danger.copy(alpha = 0.15f)
                            canSend -> palette.accentFill.fill
                            else -> palette.foreground.copy(alpha = 0.08f)
                        },
                        onClick = {
                            if (isStreaming) {
                                onStop()
                            } else if (canSend) {
                                onSend()
                            }
                        },
                        enabled = (if (isStreaming) canStop else canSend) && !isReadOnly
                    ) {
                        AnimatedContent(
                            targetState = isStreaming,
                            transitionSpec = {
                                if (reduceMotion) {
                                    EnterTransition.None togetherWith ExitTransition.None
                                } else {
                                    (scaleIn(AidenMotion.spatialExpressiveSpring()) + fadeIn(AidenMotion.short()))
                                        .togetherWith(scaleOut(AidenMotion.spatialExpressiveSpring()) + fadeOut(AidenMotion.short()))
                                }
                            },
                            label = "send_stop_morph"
                        ) { streaming ->
                            if (streaming) {
                                Icon(
                                    imageVector = Icons.Default.Stop,
                                    contentDescription = stringResource(R.string.chat_composer_stop_generation),
                                    tint = palette.dangerText,
                                    modifier = Modifier.size(16.dp)
                                )
                            } else {
                                Icon(
                                    imageVector = Icons.Default.ArrowUpward,
                                    contentDescription = stringResource(R.string.chat_composer_send),
                                    tint = if (canSend) palette.accentFill.content else palette.secondary.copy(alpha = 0.45f),
                                    modifier = Modifier.size(18.dp)
                                )
                            }
                        }
                    }
                }
            }

            // Brief inline receipt for admitted/committed run inputs
            AidenComposerReveal(value = runInputReceipt) { receipt ->
                Text(
                    text = receipt,
                    style = MaterialTheme.typography.labelSmall,
                    color = palette.secondary,
                    modifier = Modifier.padding(start = 4.dp, top = 4.dp)
                )
            }

            // Voice Error Hint if applicable
            AidenComposerReveal(value = voiceErrorMessage?.takeIf { !isVoiceListening }) { message ->
                Text(
                    text = message,
                    style = MaterialTheme.typography.labelSmall,
                    color = palette.dangerText,
                    modifier = Modifier.padding(start = 4.dp, top = 4.dp)
                )
            }
        }
    }

    if (showCamera) {
        AidenAttachmentCameraSheet(
            onBack = { showCamera = false },
            onDismiss = { showCamera = false },
            onCaptured = { photo ->
                showCamera = false
                val directSink = onCameraPhotoCaptured
                if (directSink != null) {
                    composerScope.launch {
                        AidenPendingAttachmentThumbnails.rememberForName(photo.fileName, photo.bytes)
                    }
                    directSink(photo)
                } else {
                    val uriSink = onAddPhotoUris
                    if (uriSink != null) {
                        composerScope.launch {
                            val cacheUri = AidenAttachmentCamera.saveTemporaryCapture(context, photo)
                            if (cacheUri != null) {
                                cacheUri.lastPathSegment?.let { name ->
                                    AidenPendingAttachmentThumbnails.rememberForName(name, photo.bytes)
                                }
                                uriSink(listOf(cacheUri))
                            }
                        }
                    }
                }
            }
        )
    }

    val previewedAttachment = previewAttachment
    if (previewedAttachment != null) {
        AidenPendingAttachmentPreviewDialog(
            attachment = previewedAttachment,
            bitmap = previewBitmap,
            loader = attachmentThumbnailLoader,
            onDismiss = {
                previewAttachment = null
                previewBitmap = null
            }
        )
    }
}

@Composable
private fun AidenComposerModelChipText(
    modelLabel: String,
    levelLabel: String?,
    modelColor: Color,
    levelColor: Color,
    modifier: Modifier = Modifier
) {
    val style = MaterialTheme.typography.labelMedium
    if (levelLabel == null) {
        Text(
            text = modelLabel,
            style = style,
            fontWeight = FontWeight.Medium,
            color = modelColor,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = modifier
        )
        return
    }
    SubcomposeLayout(modifier = modifier) { constraints ->
        val fullPlaceables = subcompose("full") {
            Text(
                text = buildAnnotatedString {
                    append(modelLabel)
                    withStyle(SpanStyle(fontWeight = FontWeight.Normal, color = levelColor)) {
                        append(" · $levelLabel")
                    }
                },
                style = style,
                fontWeight = FontWeight.Medium,
                color = modelColor,
                maxLines = 1,
                softWrap = false
            )
        }.map { it.measure(constraints.copy(minWidth = 0, maxWidth = Constraints.Infinity)) }
        val fullWidth = fullPlaceables.maxOfOrNull { it.width } ?: 0
        if (fullWidth <= constraints.maxWidth) {
            val height = fullPlaceables.maxOfOrNull { it.height } ?: 0
            layout(fullWidth.coerceIn(constraints.minWidth, constraints.maxWidth), height) {
                fullPlaceables.forEach { it.placeRelative(0, 0) }
            }
        } else {
            val modelPlaceables = subcompose("modelOnly") {
                Text(
                    text = modelLabel,
                    style = style,
                    fontWeight = FontWeight.Medium,
                    color = modelColor,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }.map { it.measure(constraints.copy(minWidth = 0)) }
            val width = modelPlaceables.maxOfOrNull { it.width } ?: 0
            val height = modelPlaceables.maxOfOrNull { it.height } ?: 0
            layout(width.coerceIn(constraints.minWidth, constraints.maxWidth), height) {
                modelPlaceables.forEach { it.placeRelative(0, 0) }
            }
        }
    }
}

@Composable
private fun AidenComposerListeningMeter(
    levelsFlow: StateFlow<List<Float>>,
    providedLevels: List<Float>?,
    modifier: Modifier = Modifier
) {
    if (providedLevels != null) {
        AidenAudioLevelMeter(levels = providedLevels, maxHeight = 20.dp, modifier = modifier)
    } else {
        val levels by levelsFlow.collectAsStateWithLifecycle()
        AidenAudioLevelMeter(levels = levels, maxHeight = 20.dp, modifier = modifier)
    }
}

private data class AidenRunInputModeOption(
    val mode: AidenStreamInputMode,
    @param:StringRes val label: Int,
    @param:StringRes val detail: Int,
    @param:StringRes val actionLabel: Int
)

// Menu order matches desktop and iOS: Steer first, then Queue.
private val runInputModeOptions = listOf(
    AidenRunInputModeOption(AidenStreamInputMode.STEER, R.string.chat_composer_mode_steer, R.string.chat_composer_mode_steer_detail, R.string.chat_composer_mode_steer_action),
    AidenRunInputModeOption(AidenStreamInputMode.QUEUE, R.string.chat_composer_mode_queue, R.string.chat_composer_mode_queue_detail, R.string.chat_composer_mode_queue_action)
)

/**
 * Send control while a response runs (desktop/iOS parity), shaped as an M3 Expressive
 * split button: the leading segment sends the draft in the current mode and the trailing
 * chevron segment opens the Steer / Queue menu. Long-pressing the leading segment opens
 * the same menu. Only the leading segment dims when there is nothing to send, so a mode
 * can still be picked before typing. While the menu is open the chevron segment rounds
 * into a full circle and its chevron turns.
 *
 * This keeps the foundation `AidenSplitButton` geometry but adds what the busy composer
 * needs and that primitive does not expose: a long-press menu, independent enablement
 * of the two segments, an announced action label, and a springing mode label.
 */
@Composable
internal fun AidenRunInputSplitButton(
    mode: AidenStreamInputMode,
    canSubmit: Boolean,
    canChooseMode: Boolean,
    onSubmit: () -> Unit,
    onPickMode: (AidenStreamInputMode) -> Unit
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val current = runInputModeOptions.first { it.mode == mode }
    val currentActionLabel = stringResource(current.actionLabel)
    val chooseActionLabel = stringResource(R.string.chat_composer_choose_action)
    var showMenu by remember { mutableStateOf(false) }
    val touchHeight = AidenComposerMetrics.TouchTarget
    val visualHeight = AidenComposerMetrics.RunInputVisualHeight
    val primaryAlpha by animateFloatAsState(
        targetValue = if (canSubmit) 1f else 0.6f,
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "run_input_primary_alpha"
    )
    val chevronRotation by animateFloatAsState(
        targetValue = if (showMenu) 180f else 0f,
        animationSpec = AidenMotion.spatial(reduceMotion),
        label = "run_input_chevron"
    )
    val trailingInner by animateDpAsState(
        targetValue = if (showMenu) visualHeight / 2 else AidenShape.SplitInner,
        animationSpec = AidenMotion.spatial(reduceMotion),
        label = "run_input_trailing_inner"
    )
    val trailingOuter by animateDpAsState(
        targetValue = if (showMenu) visualHeight / 2 else visualHeight / 2,
        animationSpec = AidenMotion.spatial(reduceMotion),
        label = "run_input_trailing_outer"
    )
    val primaryShape = aidenGroupItemShape(0, 2, visualHeight / 2, AidenShape.SplitInner, AidenGroupOrientation.HORIZONTAL)
    val trailingShape = RoundedCornerShape(
        topStart = trailingInner,
        bottomStart = trailingInner,
        topEnd = trailingOuter,
        bottomEnd = trailingOuter
    )
    val primaryInteraction = remember { MutableInteractionSource() }
    val menuInteraction = remember { MutableInteractionSource() }

    // Full 44dp hit targets matching iOS, with crisp 34dp M3 Expressive split segments inset inside.
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(AidenShape.GroupGap),
        modifier = Modifier.height(IntrinsicSize.Min).heightIn(min = touchHeight)
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .fillMaxHeight()
                .widthIn(min = touchHeight)
                .combinedClickable(
                    interactionSource = primaryInteraction,
                    indication = null,
                    enabled = canChooseMode,
                    role = Role.Button,
                    onLongClickLabel = chooseActionLabel,
                    onLongClick = { showMenu = true },
                    onClick = { if (canSubmit) onSubmit() }
                )
                .semantics {
                    contentDescription = currentActionLabel
                    if (!canSubmit) disabled()
                }
        ) {
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .heightIn(min = visualHeight)
                    .graphicsLayer { alpha = primaryAlpha }
                    .tactilePress(primaryInteraction)
                    .clip(primaryShape)
                    .background(palette.accentFill.fill)
                    .indication(primaryInteraction, ripple(bounded = true))
                    .padding(start = 13.dp, end = 10.dp, top = 6.dp, bottom = 6.dp)
            ) {
                AnimatedContent(
                    targetState = current.label,
                    transitionSpec = {
                        if (reduceMotion) {
                            EnterTransition.None togetherWith ExitTransition.None
                        } else {
                            (slideInVertically(AidenMotion.spatialExpressiveSpring()) { it / 2 } +
                                fadeIn(AidenMotion.short()))
                                .togetherWith(
                                    slideOutVertically(AidenMotion.spatialExpressiveSpring()) { -it / 2 } +
                                        fadeOut(AidenMotion.short())
                                )
                                .using(SizeTransform(clip = true))
                        }
                    },
                    label = "run_input_mode_label"
                ) { label ->
                    Text(
                        text = stringResource(label),
                        style = MaterialTheme.typography.labelMedium,
                        fontWeight = FontWeight.SemiBold,
                        color = palette.accentFill.content,
                        maxLines = 1,
                        // The segment announces its action instead.
                        modifier = Modifier.clearAndSetSemantics {}
                    )
                }
            }
        }
        Box {
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .fillMaxHeight()
                    .width(touchHeight)
                    .clickable(
                        interactionSource = menuInteraction,
                        indication = null,
                        enabled = canChooseMode,
                        role = Role.Button,
                        onClick = { showMenu = !showMenu }
                    )
                    .semantics {
                        role = Role.Button
                        contentDescription = chooseActionLabel
                    }
            ) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(width = visualHeight, height = visualHeight)
                        .tactilePress(menuInteraction)
                        .clip(trailingShape)
                        .background(palette.accentFill.fill)
                        .indication(menuInteraction, ripple(bounded = true))
                ) {
                    Icon(
                        imageVector = Icons.Default.KeyboardArrowDown,
                        contentDescription = null,
                        tint = palette.accentFill.content,
                        modifier = Modifier
                            .size(16.dp)
                            .graphicsLayer { rotationZ = chevronRotation }
                    )
                }
            }
            DropdownMenu(
                expanded = showMenu,
                onDismissRequest = { showMenu = false },
                shape = MaterialTheme.shapes.large,
                containerColor = MaterialTheme.colorScheme.surfaceContainer
            ) {
                runInputModeOptions.forEach { option ->
                    val isCurrent = option.mode == mode
                    DropdownMenuItem(
                        text = {
                            Column {
                                Text(
                                    text = stringResource(option.label),
                                    style = MaterialTheme.typography.bodyMedium,
                                    fontWeight = if (isCurrent) FontWeight.SemiBold else FontWeight.Normal,
                                    color = palette.foreground
                                )
                                Text(
                                    text = stringResource(option.detail),
                                    style = MaterialTheme.typography.bodySmall,
                                    color = palette.secondary
                                )
                            }
                        },
                        trailingIcon = {
                            if (isCurrent) {
                                Icon(Icons.Default.Check, contentDescription = null, tint = palette.accent, modifier = Modifier.size(18.dp))
                            } else {
                                Spacer(modifier = Modifier.size(18.dp))
                            }
                        },
                        onClick = {
                            showMenu = false
                            onPickMode(option.mode)
                        },
                        modifier = Modifier.semantics { selected = isCurrent }
                    )
                }
            }
        }
    }
}

/** `/` skill and `@` mention suggestion rows, bounded to the shared visible
 * maximum. Selecting a row is a pure composer action — skill rows set the
 * pending lease, mention rows insert plain text. */
@Composable
private fun AidenComposerSuggestionList(
    suggestions: List<AidenComposerSuggestion>,
    palette: AidenPalette,
    onSelect: (AidenComposerSuggestion) -> Unit,
    modifier: Modifier = Modifier
) {
    val visible = suggestions.take(6)
    Surface(
        color = MaterialTheme.colorScheme.surfaceContainer,
        shape = MaterialTheme.shapes.medium,
        modifier = modifier
    ) {
        Column(modifier = Modifier.fillMaxWidth()) {
            visible.forEachIndexed { index, suggestion ->
                val enabled = when (suggestion) {
                    is AidenComposerSuggestion.Skill -> suggestion.entry.available
                    else -> true
                }
                val label = when (suggestion) {
                    is AidenComposerSuggestion.Skill ->
                        if (suggestion.entry.available) stringResource(R.string.chat_composer_suggest_skill, suggestion.entry.name)
                        else stringResource(R.string.chat_composer_suggest_skill_unavailable, suggestion.entry.name)
                    is AidenComposerSuggestion.Agent -> stringResource(R.string.chat_composer_suggest_agent, suggestion.agent.label)
                    is AidenComposerSuggestion.File -> stringResource(R.string.chat_composer_suggest_file, suggestion.entry.displayPath)
                }
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier
                        .fillMaxWidth()
                        .semantics(mergeDescendants = true) { contentDescription = label }
                        .clickable(enabled = enabled) { onSelect(suggestion) }
                        .padding(horizontal = 10.dp, vertical = 8.dp)
                ) {
                    when (suggestion) {
                        is AidenComposerSuggestion.Skill -> {
                            Icon(
                                imageVector = Icons.Default.Code,
                                contentDescription = null,
                                tint = palette.secondary,
                                modifier = Modifier.size(15.dp)
                            )
                            Spacer(modifier = Modifier.width(8.dp))
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = "/${suggestion.entry.name}",
                                    style = MaterialTheme.typography.bodyMedium,
                                    fontWeight = FontWeight.Medium,
                                    color = if (suggestion.entry.available) palette.foreground else palette.secondary,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis
                                )
                                Text(
                                    text = if (suggestion.entry.available) suggestion.entry.description else suggestion.entry.unavailableReason.orEmpty(),
                                    style = MaterialTheme.typography.labelSmall,
                                    color = palette.secondary,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis
                                )
                            }
                            Spacer(modifier = Modifier.width(8.dp))
                            Text(
                                text = suggestion.entry.source.rawValue,
                                style = MaterialTheme.typography.labelSmall,
                                color = palette.secondary.copy(alpha = 0.85f),
                                maxLines = 1
                            )
                        }
                        is AidenComposerSuggestion.Agent -> {
                            Icon(
                                imageVector = Icons.Default.Person,
                                contentDescription = null,
                                tint = palette.secondary,
                                modifier = Modifier.size(15.dp)
                            )
                            Spacer(modifier = Modifier.width(8.dp))
                            Text(
                                text = suggestion.agent.label,
                                style = MaterialTheme.typography.bodyMedium,
                                fontWeight = FontWeight.Medium,
                                color = palette.foreground,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.weight(1f)
                            )
                            Spacer(modifier = Modifier.width(8.dp))
                            Text(
                                text = stringResource(R.string.chat_composer_suggest_agent_tag),
                                style = MaterialTheme.typography.labelSmall,
                                color = palette.secondary.copy(alpha = 0.85f),
                                maxLines = 1
                            )
                        }
                        is AidenComposerSuggestion.File -> {
                            Icon(
                                imageVector = Icons.Default.Description,
                                contentDescription = null,
                                tint = palette.secondary,
                                modifier = Modifier.size(15.dp)
                            )
                            Spacer(modifier = Modifier.width(8.dp))
                            Text(
                                text = suggestion.entry.displayPath,
                                style = MaterialTheme.typography.bodyMedium,
                                fontWeight = FontWeight.Medium,
                                color = palette.foreground,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.weight(1f)
                            )
                            Spacer(modifier = Modifier.width(8.dp))
                            Text(
                                text = stringResource(R.string.chat_composer_suggest_file_tag),
                                style = MaterialTheme.typography.labelSmall,
                                color = palette.secondary.copy(alpha = 0.85f),
                                maxLines = 1
                            )
                        }
                    }
                }
                if (index != visible.lastIndex) {
                    HorizontalDivider(color = palette.secondary.copy(alpha = 0.15f))
                }
            }
        }
    }
}

/** The bar over the composer while attachments go to the Mac, with a Stop. */
@Composable
internal fun AidenUploadProgressRow(progress: AidenUploadProgress, onCancel: () -> Unit) {
    val palette = AidenTheme.palette
    val title = if (progress.count > 1) {
        stringResource(R.string.chat_composer_uploading_of, progress.index + 1, progress.count)
    } else {
        stringResource(R.string.chat_composer_uploading)
    }
    val percent = stringResource(R.string.chat_composer_upload_percent, progress.percent)
    Surface(
        color = palette.canvas.copy(alpha = 0.7f),
        shape = MaterialTheme.shapes.medium,
        modifier = Modifier
            .fillMaxWidth()
            .padding(bottom = 8.dp)
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.padding(start = 12.dp)
        ) {
            Column(
                verticalArrangement = Arrangement.spacedBy(6.dp),
                modifier = Modifier
                    .weight(1f)
                    .clearAndSetSemantics { contentDescription = "$title, $percent" }
            ) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        text = title,
                        style = MaterialTheme.typography.labelMedium,
                        color = palette.foreground,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f)
                    )
                    Text(
                        text = percent,
                        style = MaterialTheme.typography.labelMedium,
                        color = palette.secondary
                    )
                }
                LinearProgressIndicator(
                    progress = { progress.overall },
                    color = palette.accent,
                    trackColor = MaterialTheme.colorScheme.surfaceContainerHigh,
                    drawStopIndicator = {},
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(4.dp)
                        .clip(MaterialTheme.shapes.extraSmall)
                )
            }
            IconButton(onClick = onCancel, modifier = Modifier.size(48.dp)) {
                Icon(
                    imageVector = Icons.Default.Close,
                    contentDescription = stringResource(R.string.chat_composer_stop_upload),
                    tint = palette.secondary,
                    modifier = Modifier.size(16.dp)
                )
            }
        }
    }
}

@Composable
private fun AidenPendingAttachmentCard(
    attachment: AidenComposerPendingAttachment,
    uploadState: AidenAttachmentUploadState,
    palette: AidenPalette,
    thumbnailLoader: (suspend (AidenComposerPendingAttachment) -> ByteArray?)?,
    onRemove: () -> Unit,
    onRetry: () -> Unit,
    onPreview: (Bitmap?) -> Unit,
    modifier: Modifier = Modifier
) {
    var bitmap by remember(attachment.id) {
        mutableStateOf(AidenPendingAttachmentThumbnails.peek(attachment.id))
    }
    var failed by remember(attachment.id) { mutableStateOf(false) }
    LaunchedEffect(attachment.id) {
        if (!attachment.isImage || bitmap != null) return@LaunchedEffect
        val loaded = AidenPendingAttachmentThumbnails.load(
            id = attachment.id,
            name = attachment.name,
            loader = thumbnailLoader?.let { loader -> { loader(attachment) } }
        )
        if (loaded != null) {
            bitmap = loaded
            failed = false
        } else if (thumbnailLoader != null) {
            failed = true
        }
    }
    val reduceMotion = aidenReduceMotion()
    var lastRingState by remember(attachment.id) { mutableStateOf<AidenAttachmentUploadState?>(null) }
    if (AidenAttachmentProgressRingModel.isRingVisible(uploadState)) {
        lastRingState = uploadState
    }
    val showScrim = uploadState is AidenAttachmentUploadState.Failed ||
        AidenAttachmentProgressRingModel.isRingVisible(uploadState)
    val shape = RoundedCornerShape(AidenAttachmentCardMetrics.cornerRadius)
    val statusDescription = when (uploadState) {
        AidenAttachmentUploadState.Ready -> stringResource(R.string.composer_parity_attachment_ready)
        AidenAttachmentUploadState.Queued -> stringResource(R.string.composer_parity_attachment_queued)
        AidenAttachmentUploadState.Preparing -> stringResource(R.string.composer_parity_attachment_preparing)
        is AidenAttachmentUploadState.Uploading -> stringResource(
            R.string.composer_parity_attachment_uploading,
            uploadState.percent
        )
        is AidenAttachmentUploadState.Failed -> stringResource(R.string.composer_parity_attachment_failed)
    }
    val isFailed = uploadState is AidenAttachmentUploadState.Failed
    val retryLabel = stringResource(R.string.composer_parity_attachment_retry)
    val previewLabel = stringResource(R.string.composer_parity_attachment_preview, attachment.name)
    Box(
        modifier = modifier
            .size(
                width = if (attachment.isImage) AidenAttachmentCardMetrics.imageSide else AidenAttachmentCardMetrics.fileWidth,
                height = if (attachment.isImage) AidenAttachmentCardMetrics.imageSide else AidenAttachmentCardMetrics.fileHeight
            )
            .clip(shape)
    ) {
        Box(
            modifier = Modifier
                .matchParentSize()
                .clickable(
                    role = Role.Button,
                    onClickLabel = if (isFailed) retryLabel else previewLabel
                ) {
                    if (isFailed) onRetry() else onPreview(bitmap)
                }
                .semantics {
                    contentDescription = attachment.name
                    stateDescription = statusDescription
                }
        ) {
            if (attachment.isImage) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .fillMaxSize()
                        .background(palette.raised)
                ) {
                    val image = bitmap
                    if (image != null) {
                        Image(
                            bitmap = image.asImageBitmap(),
                            contentDescription = null,
                            contentScale = ContentScale.Crop,
                            modifier = Modifier.fillMaxSize()
                        )
                    } else {
                        Icon(
                            imageVector = if (failed) Icons.Default.BrokenImage else Icons.Default.Image,
                            contentDescription = null,
                            tint = palette.secondary,
                            modifier = Modifier.size(24.dp)
                        )
                    }
                }
            } else {
                Column(
                    verticalArrangement = Arrangement.SpaceBetween,
                    modifier = Modifier
                        .fillMaxSize()
                        .background(palette.raised)
                        .padding(9.dp)
                ) {
                    Icon(
                        imageVector = Icons.Default.Description,
                        contentDescription = null,
                        tint = palette.foreground,
                        modifier = Modifier.size(20.dp)
                    )
                    Text(
                        text = attachment.name,
                        style = MaterialTheme.typography.labelSmall,
                        fontWeight = FontWeight.Medium,
                        color = palette.foreground,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis
                    )
                }
            }

            AnimatedVisibility(
                visible = showScrim,
                enter = fadeIn(AidenMotion.nonSpatial(reduceMotion)),
                exit = fadeOut(AidenMotion.nonSpatial(reduceMotion)),
                modifier = Modifier.fillMaxSize()
            ) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .fillMaxSize()
                        .background(Color.Black.copy(alpha = 0.45f))
                ) {
                    val ringState = uploadState.takeIf { AidenAttachmentProgressRingModel.isRingVisible(it) }
                        ?: lastRingState.takeIf { uploadState !is AidenAttachmentUploadState.Failed }
                    if (ringState != null) {
                        AidenAttachmentProgressRing(state = ringState, tint = Color.White)
                    }
                }
            }
        }

        if (isFailed) {
            val retryInteraction = remember { MutableInteractionSource() }
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .align(Alignment.Center)
                    .size(AidenUi.MinimumTouchTarget)
                    .clip(CircleShape)
                    .clickable(
                        interactionSource = retryInteraction,
                        indication = ripple(),
                        role = Role.Button,
                        onClick = onRetry
                    )
                    .tactilePress(retryInteraction)
                    .semantics { contentDescription = retryLabel }
            ) {
                Icon(
                    imageVector = Icons.Default.Refresh,
                    contentDescription = null,
                    tint = Color.White,
                    modifier = Modifier.size(24.dp)
                )
            }
        }

        val removeLabel = stringResource(R.string.chat_composer_remove_attachment, attachment.name)
        val removeInteraction = remember { MutableInteractionSource() }
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .align(Alignment.TopEnd)
                .size(28.dp)
                .clip(CircleShape)
                .clickable(
                    interactionSource = removeInteraction,
                    indication = ripple(),
                    role = Role.Button,
                    onClick = onRemove
                )
                .tactilePress(removeInteraction)
                .semantics { contentDescription = removeLabel }
        ) {
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .size(22.dp)
                    .clip(CircleShape)
                    .background(Color.Black.copy(alpha = 0.66f))
            ) {
                Icon(
                    imageVector = Icons.Default.Close,
                    contentDescription = null,
                    tint = Color.White,
                    modifier = Modifier.size(12.dp)
                )
            }
        }
    }
}

@Composable
private fun AidenPendingAttachmentPreviewDialog(
    attachment: AidenComposerPendingAttachment,
    bitmap: Bitmap?,
    loader: (suspend (AidenComposerPendingAttachment) -> ByteArray?)?,
    onDismiss: () -> Unit
) {
    var displayBitmap by remember(attachment.id) { mutableStateOf(bitmap) }
    val currentLoader by rememberUpdatedState(loader)
    LaunchedEffect(attachment.id) {
        val imageLoader = currentLoader ?: return@LaunchedEffect
        val bytes = runCatching { imageLoader(attachment) }.getOrNull() ?: return@LaunchedEffect
        val full = withContext(Dispatchers.IO) {
            AidenPendingAttachmentThumbnails.decodeBounded(
                bytes,
                maxPixelSize = AidenAttachmentCardMetrics.fullPreviewMaxPixelDimension
            )
        } ?: return@LaunchedEffect
        displayBitmap = full
    }
    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(
            usePlatformDefaultWidth = false,
            decorFitsSystemWindows = false
        )
    ) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(Color.Black)
                .systemBarsPadding()
        ) {
            val image = displayBitmap
            if (image != null) {
                Image(
                    bitmap = image.asImageBitmap(),
                    contentDescription = attachment.name,
                    contentScale = ContentScale.Fit,
                    modifier = Modifier
                        .fillMaxSize()
                        .padding(24.dp)
                )
            }
            IconButton(
                onClick = onDismiss,
                modifier = Modifier
                    .align(Alignment.TopStart)
                    .padding(12.dp)
                    .size(AidenUi.MinimumTouchTarget)
            ) {
                Icon(
                    imageVector = Icons.Default.Close,
                    contentDescription = stringResource(R.string.composer_parity_preview_close),
                    tint = Color.White
                )
            }
        }
    }
}

@Composable
private fun AidenHoldToTalkMicButton(
    isListening: Boolean,
    reduceMotion: Boolean,
    enabled: Boolean,
    palette: AidenPalette,
    onTap: () -> Unit,
    onHoldBegan: () -> Unit,
    onHoldEnded: () -> Unit,
    onSlideCancel: () -> Unit,
    onHoldingChanged: (Boolean) -> Unit
) {
    val haptics = LocalAidenHaptics.current
    val scope = rememberCoroutineScope()
    val density = LocalDensity.current
    val cancelThresholdPx = remember(density) { with(density) { 64.dp.toPx() } }
    val tracker = remember { AidenHoldToTalkTracker() }
    val micInteraction = remember { MutableInteractionSource() }
    val micFocused by micInteraction.collectIsFocusedAsState()
    var isPressed by remember { mutableStateOf(false) }
    var isHolding by remember { mutableStateOf(false) }
    val currentEnabled by rememberUpdatedState(enabled)
    val currentOnTap by rememberUpdatedState(onTap)
    val currentOnHoldBegan by rememberUpdatedState(onHoldBegan)
    val currentOnHoldEnded by rememberUpdatedState(onHoldEnded)
    val currentOnSlideCancel by rememberUpdatedState(onSlideCancel)
    val currentOnHoldingChanged by rememberUpdatedState(onHoldingChanged)
    val currentHaptics by rememberUpdatedState(haptics)

    val corner by animateDpAsState(
        targetValue = aidenComposerActionCornerRadius(
            aidenComposerVoiceActionState(isListening),
            AidenComposerMetrics.ActionVisualSize
        ),
        animationSpec = AidenMotion.spatial(reduceMotion),
        label = "composer_mic_corner"
    )
    val fill by animateColorAsState(
        targetValue = when {
            isListening -> MaterialTheme.colorScheme.primaryContainer
            isPressed -> palette.foreground.copy(alpha = 0.08f)
            else -> Color.Transparent
        },
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "composer_mic_fill"
    )
    val scale by animateFloatAsState(
        targetValue = AidenMotion.pressedScale(isPressed, reduceMotion),
        animationSpec = AidenMotion.snappy(reduceMotion),
        label = "composer_mic_scale"
    )
    val label = stringResource(
        if (isListening) R.string.chat_composer_stop_voice else R.string.chat_composer_start_voice
    )
    val holdHint = stringResource(R.string.composer_parity_voice_hold_hint)
    val slideHint = stringResource(R.string.composer_parity_voice_slide_to_cancel)

    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .size(AidenComposerMetrics.TouchTarget)
            .onKeyEvent { event ->
                if (!currentEnabled || !isAidenMicActivationKey(event.key)) return@onKeyEvent false
                when (event.type) {
                    KeyEventType.KeyDown -> true
                    KeyEventType.KeyUp -> {
                        currentHaptics.selection()
                        currentOnTap()
                        true
                    }
                    else -> false
                }
            }
            .focusable(enabled = enabled, interactionSource = micInteraction)
            .pointerInput(Unit) {
                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    if (!currentEnabled) return@awaitEachGesture
                    tracker.press()
                    isPressed = true
                    val startX = down.position.x
                    val startY = down.position.y
                    val touchSlop = viewConfiguration.touchSlop
                    var cancelled = false
                    val holdJob = scope.launch {
                        delay(AidenHoldToTalkTracker.HOLD_DELAY_MS)
                        if (tracker.holdTimerFired() == AidenHoldToTalkTracker.Event.HOLD_BEGAN) {
                            isHolding = true
                            currentOnHoldingChanged(true)
                            currentHaptics.impactLight()
                            currentOnHoldBegan()
                        }
                    }
                    try {
                        while (true) {
                            val event = awaitPointerEvent()
                            val change = event.changes.firstOrNull { it.id == down.id } ?: break
                            if (!change.pressed) {
                                holdJob.cancel()
                                val released = tracker.release()
                                isPressed = false
                                if (isHolding) {
                                    isHolding = false
                                    currentOnHoldingChanged(false)
                                }
                                when (released) {
                                    AidenHoldToTalkTracker.Event.TAP -> {
                                        currentHaptics.selection()
                                        currentOnTap()
                                    }
                                    AidenHoldToTalkTracker.Event.HOLD_ENDED -> {
                                        currentHaptics.impactLight()
                                        currentOnHoldEnded()
                                    }
                                    else -> Unit
                                }
                                break
                            }
                            val dx = change.position.x - startX
                            val dy = change.position.y - startY
                            val outsideBounds = change.position.x < 0f || change.position.y < 0f ||
                                change.position.x > size.width || change.position.y > size.height
                            if (!cancelled && !isHolding && (outsideBounds || abs(dy) > touchSlop)) {
                                holdJob.cancel()
                                tracker.cancelBeforeHold()
                                cancelled = true
                                change.consume()
                            } else if (!cancelled && dx <= -cancelThresholdPx) {
                                holdJob.cancel()
                                val cancelledEvent = tracker.slideCancelled()
                                cancelled = true
                                if (cancelledEvent == AidenHoldToTalkTracker.Event.SLIDE_TO_CANCEL) {
                                    if (isHolding) {
                                        isHolding = false
                                        currentOnHoldingChanged(false)
                                    }
                                    currentHaptics.warning()
                                    currentOnSlideCancel()
                                }
                                change.consume()
                            } else if (cancelled) {
                                change.consume()
                            }
                        }
                    } finally {
                        holdJob.cancel()
                        if (tracker.isPressed) {
                            tracker.release()
                            isPressed = false
                            if (isHolding) {
                                isHolding = false
                                currentOnHoldingChanged(false)
                            }
                        }
                    }
                }
            }
            .semantics {
                role = Role.Button
                contentDescription = label
                if (isHolding) {
                    stateDescription = slideHint
                } else if (!isListening) {
                    stateDescription = holdHint
                }
                if (enabled) {
                    onClick(label = label) {
                        currentOnTap()
                        true
                    }
                } else {
                    disabled()
                }
            }
    ) {
        val visualShape = RoundedCornerShape(corner)
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .size(AidenComposerMetrics.ActionVisualSize)
                .graphicsLayer {
                    scaleX = scale
                    scaleY = scale
                }
                .clip(visualShape)
                .background(fill)
                .then(
                    if (micFocused) Modifier.border(BorderStroke(2.dp, palette.focusRing), visualShape)
                    else Modifier
                )
        ) {
            if (isListening) {
                // The separate level meter already shows the live voice; the mic button
                // keeps a single crisp stop glyph instead of a competing waveform.
                Icon(
                    imageVector = Icons.Default.Stop,
                    contentDescription = null,
                    tint = palette.accent,
                    modifier = Modifier.size(16.dp)
                )
            } else {
                Icon(
                    imageVector = Icons.Outlined.Mic,
                    contentDescription = null,
                    tint = if (enabled) palette.secondary else palette.secondary.copy(alpha = 0.4f),
                    modifier = Modifier.size(20.dp)
                )
            }
        }
    }
}

/** Keyboard keys that activate the focused hold-to-talk mic button on KeyUp. */
internal fun isAidenMicActivationKey(key: Key): Boolean =
    key == Key.Enter || key == Key.NumPadEnter || key == Key.Spacebar
