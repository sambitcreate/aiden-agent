package sbtbiswas.AidenOnTheGo.features.bots

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextField
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarColor
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarRecipe
import sbtbiswas.AidenOnTheGo.models.AidenBotCapabilityCatalog
import sbtbiswas.AidenOnTheGo.models.AidenBotCreateRequest
import sbtbiswas.AidenOnTheGo.models.AidenBotSemanticAvatar
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenPrimaryButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonBlock
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTonalButton
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReadableWidth
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.aidenTextFieldColors
import java.util.Locale
import kotlin.math.cos
import kotlin.math.sin

/** One card of Meet your Bot: the look first, then its name, its computer and what it can use. */
enum class AidenBotHatchStep { LOOK, NAME, COMPUTER, CONNECTIONS }

data class AidenBotHatchPosition(val index: Int, val count: Int)

/**
 * Where Meet your Bot is and where Continue and Back take it. The steps are worked out from
 * whether there is a computer to choose, so a computer pairing or going away mid-flow never
 * strands the page on a step that no longer exists.
 */
@Stable
class AidenBotHatchFlow(initialStep: AidenBotHatchStep = AidenBotHatchStep.LOOK) {
    var step: AidenBotHatchStep by mutableStateOf(initialStep)
        private set

    companion object {
        fun steps(showsComputer: Boolean): List<AidenBotHatchStep> =
            AidenBotHatchStep.entries.filter { it != AidenBotHatchStep.COMPUTER || showsComputer }
    }

    fun position(showsComputer: Boolean): AidenBotHatchPosition {
        val steps = steps(showsComputer)
        return AidenBotHatchPosition(steps.indexOf(resolved(steps)).coerceAtLeast(0), steps.size)
    }

    fun isLast(showsComputer: Boolean): Boolean =
        resolved(steps(showsComputer)) == AidenBotHatchStep.CONNECTIONS

    fun isFirst(showsComputer: Boolean): Boolean =
        resolved(steps(showsComputer)) == AidenBotHatchStep.LOOK

    /** Whether Continue (or Create, on the last card) may be pressed. */
    fun canContinue(showsComputer: Boolean, nameIsValid: Boolean, machineCanStart: Boolean): Boolean =
        when (resolved(steps(showsComputer))) {
            AidenBotHatchStep.LOOK -> true
            AidenBotHatchStep.NAME -> nameIsValid
            AidenBotHatchStep.COMPUTER -> machineCanStart
            AidenBotHatchStep.CONNECTIONS -> nameIsValid && machineCanStart
        }

    /** Moves to the next card. False on the last one. */
    fun advance(showsComputer: Boolean): Boolean {
        val steps = steps(showsComputer)
        val current = resolved(steps)
        val index = steps.indexOf(current)
        if (index < 0 || index + 1 >= steps.size) {
            step = current
            return false
        }
        step = steps[index + 1]
        return true
    }

    /** Moves to the card before. False on the first one. */
    fun back(showsComputer: Boolean): Boolean {
        val steps = steps(showsComputer)
        val current = resolved(steps)
        val index = steps.indexOf(current)
        if (index <= 0) {
            step = current
            return false
        }
        step = steps[index - 1]
        return true
    }

    private fun resolved(steps: List<AidenBotHatchStep>): AidenBotHatchStep =
        if (step in steps) step else AidenBotHatchStep.CONNECTIONS
}

/** What Meet your Bot says and shows. */
object AidenBotHatchCopy {
    /** "Meet your Bot" until it has a name, then "Meet Meal Planner". */
    fun title(
        name: String,
        unnamed: String = "Meet your Bot",
        namedFormat: String = "Meet %1\$s",
        locale: Locale = Locale.getDefault()
    ): String {
        val trimmed = name.trim()
        return if (trimmed.isEmpty()) unnamed else String.format(locale, namedFormat, trimmed)
    }

    /** The name the Mac would take for a new Bot. */
    fun isValidName(name: String): Boolean = try {
        AidenBotCreateRequest(
            name = name.trim(),
            purpose = "",
            instructions = AIDEN_BOT_DEFAULT_INSTRUCTIONS,
            avatar = AidenBotSemanticAvatar.Recipe(AidenBotCharacter.DEFAULT)
        )
        true
    } catch (_: Exception) {
        false
    }

    /** What a new Bot made with Full Access can reach, as the "Can use" card shows it. */
    fun canUseItems(
        catalog: AidenBotCapabilityCatalog,
        filesLabel: String = "Files",
        terminalLabel: String = "Terminal"
    ): List<AidenBotCapabilityItem> {
        val items = mutableListOf<AidenBotCapabilityItem>()
        for (option in catalog.connections) {
            if (option.available) {
                items += AidenBotCapabilityItem(option.id, symbol(option.id, option.label, "link"), option.label, AidenBotCapabilityAccess.ALLOWED)
            }
        }
        for (option in catalog.otherCapabilities) {
            if (option.available) {
                items += AidenBotCapabilityItem(option.id, symbol(option.id, option.label, "sparkles"), option.label, AidenBotCapabilityAccess.ALLOWED)
            }
        }
        if (catalog.fileScopes.any { it.available }) {
            items += AidenBotCapabilityItem("aiden-files", "folder", filesLabel, AidenBotCapabilityAccess.ALLOWED)
        }
        if (catalog.shellAvailable) {
            items += AidenBotCapabilityItem("aiden-terminal", "terminal", terminalLabel, AidenBotCapabilityAccess.ALLOWED)
        }
        if (catalog.skillsEnabled) {
            for (option in catalog.skills) {
                if (option.available) {
                    items += AidenBotCapabilityItem(option.id, symbol(option.id, option.label, "puzzlepiece.extension"), option.label, AidenBotCapabilityAccess.ALLOWED)
                }
            }
        }
        return items
    }

    private fun symbol(id: String, label: String, fallback: String): String {
        val key = "$id $label".lowercase()
        return when {
            key.contains("mail") -> "envelope"
            key.contains("calendar") -> "calendar"
            key.contains("web") || key.contains("search") || key.contains("browser") -> "globe"
            key.contains("note") -> "note.text"
            key.contains("contact") -> "person.crop.circle"
            else -> fallback
        }
    }

    /** A spread of shapes, each in a different colour: the looks a new Bot offers first. */
    val defaultLooks: List<AidenBotAvatarRecipe> = listOf(
        AidenBotAvatarRecipe(shape = sbtbiswas.AidenOnTheGo.models.AidenBotAvatarShape.ORB, color = AidenBotAvatarColor.SKY),
        AidenBotAvatarRecipe(shape = sbtbiswas.AidenOnTheGo.models.AidenBotAvatarShape.DROP, color = AidenBotAvatarColor.MINT),
        AidenBotAvatarRecipe(shape = sbtbiswas.AidenOnTheGo.models.AidenBotAvatarShape.HEX, color = AidenBotAvatarColor.SUN),
        AidenBotAvatarRecipe(shape = sbtbiswas.AidenOnTheGo.models.AidenBotAvatarShape.WISP, color = AidenBotAvatarColor.LILAC),
        AidenBotAvatarRecipe(shape = sbtbiswas.AidenOnTheGo.models.AidenBotAvatarShape.CLOUD, color = AidenBotAvatarColor.CORAL),
        AidenBotAvatarRecipe(shape = sbtbiswas.AidenOnTheGo.models.AidenBotAvatarShape.SQUIRCLE, color = AidenBotAvatarColor.AQUA)
    )
}

/** One computer the hatch flow can place the Bot on. */
data class AidenBotHatchMachine(
    val id: String,
    val name: String,
    val detail: String?,
    val isOffline: Boolean,
    val canStart: Boolean
)

/** Alias matching multi-machine Bot creation callers. */
typealias AidenBotHatchMachineOption = AidenBotHatchMachine

/**
 * Meet your Bot: a warm intro in the new Bot's colour, one card per step. The look comes first,
 * then its name, the computer it lives on (when there is more than one) and what it can use.
 */
@Composable
fun AidenBotHatchScreen(
    name: String,
    avatar: AidenBotAvatarRecipe,
    onNameChange: (String) -> Unit,
    onAvatarChange: (AidenBotAvatarRecipe) -> Unit,
    onClose: () -> Unit,
    modifier: Modifier = Modifier,
    showsComputer: Boolean = false,
    machines: List<AidenBotHatchMachine> = emptyList(),
    selectedMachineId: String? = null,
    onSelectMachine: (String) -> Unit = {},
    machineCanStart: Boolean = true,
    catalog: AidenBotCapabilityCatalog? = null,
    catalogError: String? = null,
    needsModel: Boolean = false,
    canCreate: Boolean = true,
    onRetryCatalog: () -> Unit = {},
    onCreate: () -> Unit = {}
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val flow = remember { AidenBotHatchFlow() }
    var movingForward by remember { mutableStateOf(true) }
    val nameIsValid = AidenBotHatchCopy.isValidName(name)
    val isLast = flow.isLast(showsComputer)
    val canContinue = flow.canContinue(showsComputer, nameIsValid, machineCanStart) && (!isLast || canCreate)
    val position = flow.position(showsComputer)
    val scrollState = rememberScrollState()
    val focusRequester = remember { FocusRequester() }
    val wash by animateColorAsState(
        targetValue = aidenBotWashColor(avatar.color, palette),
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "BotHatchWash"
    )
    val closeLabel = stringResource(R.string.action_close)
    val backLabel = stringResource(R.string.action_back)
    val unnamedTitle = stringResource(R.string.bot_hatch_title_unnamed)
    val namedTitleFormat = stringResource(R.string.bot_hatch_title_named)
    val stepProgressDescription = stringResource(R.string.bot_hatch_step_progress, position.index + 1, position.count)

    fun move(forward: Boolean) {
        movingForward = forward
        if (forward) flow.advance(showsComputer) else flow.back(showsComputer)
    }

    BackHandler {
        if (!flow.isFirst(showsComputer)) move(forward = false) else onClose()
    }

    LaunchedEffect(flow.step) {
        if (flow.step == AidenBotHatchStep.NAME) {
            runCatching { focusRequester.requestFocus() }
        } else {
            scrollState.scrollTo(0)
        }
    }

    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        modifier = modifier
            .fillMaxSize()
            .background(Brush.verticalGradient(listOf(wash, palette.canvas)))
            .imePadding()
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier
                .fillMaxWidth()
                .statusBarsPadding()
                .padding(horizontal = 20.dp, vertical = 10.dp)
        ) {
            AidenBotHatchCircleButton(
                icon = Icons.Default.Close,
                contentDescription = closeLabel,
                onClick = onClose
            )
            AnimatedVisibility(
                visible = !flow.isFirst(showsComputer),
                enter = if (reduceMotion) EnterTransition.None else fadeIn(AidenMotion.short()),
                exit = if (reduceMotion) ExitTransition.None else fadeOut(AidenMotion.short())
            ) {
                AidenBotHatchCircleButton(
                    icon = Icons.AutoMirrored.Filled.ArrowBack,
                    contentDescription = backLabel,
                    onClick = { move(forward = false) }
                )
            }
        }
        Column(
            modifier = Modifier
                .weight(1f)
                .fillMaxWidth()
                .verticalScroll(scrollState),
            horizontalAlignment = Alignment.CenterHorizontally
        ) {
            AnimatedContent(
                targetState = flow.step,
                transitionSpec = {
                    if (reduceMotion) {
                        EnterTransition.None togetherWith ExitTransition.None
                    } else {
                        val slideSpec = AidenMotion.smooth<IntOffset>(reduceMotion = false)
                        val fadeSpec = AidenMotion.short<Float>(reduceMotion = false)
                        if (movingForward) {
                            (slideInHorizontally(slideSpec) { it / 3 } + fadeIn(fadeSpec)) togetherWith
                                (slideOutHorizontally(slideSpec) { -it / 3 } + fadeOut(fadeSpec))
                        } else {
                            (slideInHorizontally(slideSpec) { -it / 3 } + fadeIn(fadeSpec)) togetherWith
                                (slideOutHorizontally(slideSpec) { it / 3 } + fadeOut(fadeSpec))
                        }
                    }
                },
                label = "BotHatchStep",
                modifier = Modifier
                    .fillMaxWidth()
                    .aidenReadableWidth()
                    .padding(horizontal = 20.dp)
                    .padding(bottom = 24.dp)
            ) { step ->
                when (step) {
                    AidenBotHatchStep.LOOK -> {
                        Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(16.dp)) {
                            Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(6.dp)) {
                                Surface(
                                    color = palette.raised,
                                    shape = CircleShape,
                                    modifier = Modifier.padding(top = 12.dp)
                                ) {
                                    Text(
                                        text = stringResource(R.string.bot_hatch_bubble),
                                        style = MaterialTheme.typography.bodyMedium,
                                        fontWeight = FontWeight.SemiBold,
                                        color = palette.foreground,
                                        textAlign = TextAlign.Center,
                                        modifier = Modifier.padding(horizontal = 18.dp, vertical = 10.dp)
                                    )
                                }
                                Box(
                                    modifier = Modifier
                                        .size(10.dp)
                                        .clip(CircleShape)
                                        .background(palette.raised)
                                )
                            }
                            AidenBotHatchReveal(avatar = avatar, name = name)
                            Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(8.dp)) {
                                Text(
                                    text = AidenBotHatchCopy.title(name, unnamedTitle, namedTitleFormat),
                                    style = MaterialTheme.typography.headlineSmall,
                                    fontWeight = FontWeight.Bold,
                                    color = palette.foreground,
                                    textAlign = TextAlign.Center
                                )
                                Text(
                                    text = stringResource(R.string.bot_hatch_intro),
                                    style = MaterialTheme.typography.bodyMedium,
                                    color = palette.secondary,
                                    textAlign = TextAlign.Center
                                )
                            }
                            AidenBotHatchLookPicker(
                                selection = avatar,
                                onSelect = onAvatarChange
                            )
                        }
                    }
                    AidenBotHatchStep.NAME -> {
                        Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(20.dp)) {
                            AidenBotHatchStepHeader(avatar = avatar, name = name, title = stringResource(R.string.bot_hatch_name_title))
                            Column(verticalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                                TextField(
                                    value = name,
                                    onValueChange = { onNameChange(it.take(80)) },
                                    placeholder = { Text(stringResource(R.string.bot_hatch_name_prompt)) },
                                    singleLine = true,
                                    textStyle = MaterialTheme.typography.titleMedium.copy(color = palette.foreground),
                                    colors = aidenTextFieldColors(),
                                    shape = MaterialTheme.shapes.large,
                                    keyboardOptions = KeyboardOptions(
                                        capitalization = KeyboardCapitalization.Words,
                                        imeAction = ImeAction.Next
                                    ),
                                    keyboardActions = KeyboardActions(onNext = {
                                        if (canContinue) {
                                            if (isLast) onCreate() else move(forward = true)
                                        }
                                    }),
                                    modifier = Modifier.fillMaxWidth().focusRequester(focusRequester)
                                )
                                Text(
                                    text = stringResource(R.string.bot_hatch_name_footer),
                                    style = MaterialTheme.typography.bodySmall,
                                    color = palette.secondary,
                                    modifier = Modifier.padding(horizontal = 4.dp)
                                )
                            }
                        }
                    }
                    AidenBotHatchStep.COMPUTER -> {
                        Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(20.dp)) {
                            AidenBotHatchStepHeader(avatar = avatar, name = name, title = stringResource(R.string.bot_hatch_computer_title))
                            Surface(color = palette.raised, shape = MaterialTheme.shapes.large, modifier = Modifier.fillMaxWidth()) {
                                Column(modifier = Modifier.selectableGroup()) {
                                    machines.forEachIndexed { index, machine ->
                                        if (index > 0) {
                                            HorizontalDivider(color = palette.canvas, modifier = Modifier.padding(horizontal = 16.dp))
                                        }
                                        val selected = machine.id == selectedMachineId
                                        val enabled = machine.canStart && !machine.isOffline
                                        Row(
                                            verticalAlignment = Alignment.CenterVertically,
                                            modifier = Modifier
                                                .fillMaxWidth()
                                                .heightIn(min = 56.dp)
                                                .selectable(
                                                    selected = selected,
                                                    enabled = enabled,
                                                    role = Role.RadioButton,
                                                    onClick = { onSelectMachine(machine.id) }
                                                )
                                                .padding(horizontal = 16.dp, vertical = 12.dp)
                                        ) {
                                            Column(Modifier.weight(1f)) {
                                                Text(
                                                    machine.name,
                                                    style = MaterialTheme.typography.bodyMedium,
                                                    fontWeight = FontWeight.SemiBold,
                                                    color = if (enabled) palette.foreground else palette.secondary
                                                )
                                                val detail = machine.detail ?: if (machine.isOffline) stringResource(R.string.bot_hatch_machine_offline) else null
                                                if (detail != null) {
                                                    Text(detail, style = MaterialTheme.typography.bodySmall, color = palette.secondary)
                                                }
                                            }
                                            if (selected) {
                                                Text(stringResource(R.string.bot_hatch_selected), style = MaterialTheme.typography.labelSmall, color = palette.accentText)
                                            }
                                        }
                                    }
                                }
                            }
                            Text(
                                text = stringResource(R.string.bot_hatch_computer_footer),
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.secondary,
                                textAlign = TextAlign.Center
                            )
                        }
                    }
                    AidenBotHatchStep.CONNECTIONS -> {
                        Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(20.dp)) {
                            AidenBotHatchStepHeader(avatar = avatar, name = name, title = stringResource(R.string.bot_hatch_connections_title))
                            when {
                                catalog != null -> {
                                    val items = AidenBotHatchCopy.canUseItems(
                                        catalog,
                                        filesLabel = stringResource(R.string.bot_hatch_files),
                                        terminalLabel = stringResource(R.string.bot_hatch_terminal)
                                    )
                                    if (items.isEmpty()) {
                                        AidenBotHatchNote(stringResource(R.string.bot_hatch_nothing_yet))
                                    } else {
                                        Surface(color = palette.raised, shape = MaterialTheme.shapes.large, modifier = Modifier.fillMaxWidth()) {
                                            Column(Modifier.padding(vertical = 4.dp)) {
                                                items.forEach { item ->
                                                    Row(
                                                        verticalAlignment = Alignment.CenterVertically,
                                                        modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp).padding(horizontal = 16.dp, vertical = 8.dp)
                                                    ) {
                                                        Icon(
                                                            aidenBotCapabilityIcon(item.symbol),
                                                            contentDescription = null,
                                                            tint = palette.secondary,
                                                            modifier = Modifier.size(18.dp)
                                                        )
                                                        Spacer(Modifier.width(12.dp))
                                                        Text(item.title, style = MaterialTheme.typography.bodyMedium, color = palette.foreground, modifier = Modifier.weight(1f))
                                                        item.access?.let { access ->
                                                            Text(stringResource(access.titleRes), style = MaterialTheme.typography.bodySmall, color = palette.secondary)
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    AidenBotHatchNote(
                                        stringResource(if (needsModel) R.string.bot_hatch_needs_model else R.string.bot_hatch_full_access)
                                    )
                                    AidenBotHatchNote(stringResource(R.string.bot_hatch_connect_later))
                                }
                                catalogError != null -> {
                                    AidenBotHatchNote(catalogError)
                                    AidenTonalButton(text = stringResource(R.string.action_try_again), onClick = onRetryCatalog)
                                    AidenBotHatchNote(stringResource(R.string.bot_hatch_full_access))
                                }
                                else -> {
                                    val loading = stringResource(R.string.bot_advanced_loading)
                                    Column(
                                        verticalArrangement = Arrangement.spacedBy(10.dp),
                                        modifier = Modifier.fillMaxWidth().semantics { contentDescription = loading }
                                    ) {
                                        AidenSkeletonBlock(width = 72.dp, height = 12.dp)
                                        AidenSkeletonBlock(height = 156.dp, shape = MaterialTheme.shapes.large)
                                        AidenSkeletonBlock(width = 220.dp, height = 12.dp)
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(12.dp),
            modifier = Modifier
                .fillMaxWidth()
                .aidenReadableWidth()
                .navigationBarsPadding()
                .padding(horizontal = 20.dp, vertical = 12.dp)
        ) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.clearAndSetSemantics { contentDescription = stepProgressDescription }
            ) {
                repeat(position.count) { index ->
                    val active = index == position.index
                    val dotWidth by animateDpAsState(
                        targetValue = if (active) 18.dp else 7.dp,
                        animationSpec = AidenMotion.snappy(reduceMotion),
                        label = "BotHatchDotWidth"
                    )
                    val dotColor by animateColorAsState(
                        targetValue = if (active) palette.foreground else palette.secondary.copy(alpha = 0.35f),
                        animationSpec = AidenMotion.nonSpatial(reduceMotion),
                        label = "BotHatchDotColor"
                    )
                    Box(
                        Modifier
                            .width(dotWidth)
                            .height(7.dp)
                            .clip(CircleShape)
                            .background(dotColor)
                    )
                }
            }
            AidenPrimaryButton(
                text = stringResource(if (isLast) R.string.bot_hatch_create else R.string.bot_hatch_continue),
                enabled = canContinue,
                onClick = {
                    if (!canContinue) return@AidenPrimaryButton
                    if (isLast) onCreate() else move(forward = true)
                },
                modifier = Modifier.fillMaxWidth()
            )
        }
    }
}

@Composable
private fun AidenBotHatchCircleButton(
    icon: ImageVector,
    contentDescription: String,
    onClick: () -> Unit
) {
    val palette = AidenTheme.palette
    Surface(
        onClick = onClick,
        shape = CircleShape,
        color = palette.raised,
        contentColor = palette.foreground,
        border = BorderStroke(0.75.dp, palette.foreground.copy(alpha = 0.08f)),
        modifier = Modifier
            .size(48.dp)
            .semantics {
                role = Role.Button
                this.contentDescription = contentDescription
            }
    ) {
        Box(contentAlignment = Alignment.Center) {
            Icon(
                imageVector = icon,
                contentDescription = null,
                tint = palette.foreground,
                modifier = Modifier.size(20.dp)
            )
        }
    }
}

@Composable
private fun AidenBotHatchStepHeader(avatar: AidenBotAvatarRecipe, name: String, title: String) {
    val palette = AidenTheme.palette
    Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(12.dp)) {
        AidenBotSemanticAvatarView(
            avatar = AidenBotSemanticAvatar.Recipe(avatar),
            name = name,
            size = 72.dp
        )
        Text(
            text = title,
            style = MaterialTheme.typography.headlineSmall,
            fontWeight = FontWeight.Bold,
            color = palette.foreground,
            textAlign = TextAlign.Center
        )
    }
}

@Composable
private fun AidenBotHatchNote(text: String) {
    Text(
        text = text,
        style = MaterialTheme.typography.bodySmall,
        color = AidenTheme.palette.secondary,
        textAlign = TextAlign.Center,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 4.dp)
    )
}

/** The new Bot large in its look, with a short celebration burst that Reduce Motion skips. */
@Composable
fun AidenBotHatchReveal(
    avatar: AidenBotAvatarRecipe,
    name: String,
    modifier: Modifier = Modifier,
    size: Dp = 128.dp
) {
    val reduceMotion = aidenReduceMotion()
    val palette = AidenTheme.palette
    val progress = remember(avatar) { Animatable(if (reduceMotion) 1f else 0f) }
    LaunchedEffect(avatar, reduceMotion) {
        if (reduceMotion) {
            progress.snapTo(1f)
        } else {
            progress.snapTo(0f)
            progress.animateTo(1f, animationSpec = AidenMotion.bouncy(reduceMotion))
        }
    }
    val value = progress.value
    val scale = 0.72f + 0.28f * value
    val alpha = if (reduceMotion) 1f else value.coerceIn(0f, 1f)
    val lookDescription = stringResource(
        R.string.bot_hatch_look_cd,
        stringResource(aidenBotAvatarShapeLabel(avatar.shape)),
        stringResource(aidenBotAvatarColorLabel(avatar.color))
    )
    Box(
        contentAlignment = Alignment.Center,
        modifier = modifier
            .size(size * 1.35f)
            .semantics { contentDescription = lookDescription }
    ) {
        if (!reduceMotion) {
            val tint = AidenBotAvatarColors.swatch(avatar.color)
            Canvas(modifier = Modifier.matchParentSize()) {
                val center = androidx.compose.ui.geometry.Offset(this.size.width / 2f, this.size.height / 2f)
                val maxRadius = this.size.minDimension * 0.48f
                val burst = (1f - value).coerceIn(0f, 1f)
                for (index in 0 until 12) {
                    val angle = (index * 30.0 + value * 60.0) * Math.PI / 180.0
                    val radius = maxRadius * (0.55f + 0.45f * value)
                    val x = center.x + cos(angle).toFloat() * radius
                    val y = center.y + sin(angle).toFloat() * radius
                    drawCircle(
                        color = tint.copy(alpha = burst * 0.55f),
                        radius = 3f + 2f * burst,
                        center = androidx.compose.ui.geometry.Offset(x, y)
                    )
                }
            }
        }
        AidenBotSemanticAvatarView(
            avatar = AidenBotSemanticAvatar.Recipe(avatar),
            name = name,
            size = size,
            state = if (reduceMotion) null else AidenBotAvatarState.DONE,
            modifier = Modifier.graphicsLayer {
                scaleX = scale
                scaleY = scale
                this.alpha = alpha
            }
        )
    }
}

@Composable
private fun AidenBotHatchLookPicker(
    selection: AidenBotAvatarRecipe,
    onSelect: (AidenBotAvatarRecipe) -> Unit
) {
    val palette = AidenTheme.palette
    Surface(
        color = palette.raised,
        shape = MaterialTheme.shapes.large,
        modifier = Modifier.fillMaxWidth()
    ) {
        Column(
            verticalArrangement = Arrangement.spacedBy(12.dp),
            modifier = Modifier.padding(vertical = 14.dp)
        ) {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(
                    text = stringResource(R.string.bot_hatch_colors_label),
                    style = MaterialTheme.typography.labelMedium,
                    color = palette.secondary,
                    modifier = Modifier.padding(horizontal = 16.dp)
                )
                Row(
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier
                        .fillMaxWidth()
                        .horizontalScroll(rememberScrollState())
                        .padding(horizontal = 16.dp)
                        .selectableGroup()
                ) {
                    AidenBotCharacter.COLORS.forEach { color ->
                        AidenBotColorSwatch(
                            color = color,
                            selected = selection.color == color,
                            onClick = { onSelect(AidenBotCharacter.withColor(selection, color)) }
                        )
                    }
                }
            }
            HorizontalDivider(color = palette.canvas, modifier = Modifier.padding(horizontal = 16.dp))
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(
                    text = stringResource(R.string.bot_hatch_shapes_label),
                    style = MaterialTheme.typography.labelMedium,
                    color = palette.secondary,
                    modifier = Modifier.padding(horizontal = 16.dp)
                )
                Row(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier
                        .fillMaxWidth()
                        .horizontalScroll(rememberScrollState())
                        .padding(horizontal = 16.dp)
                        .selectableGroup()
                ) {
                    AidenBotCharacter.SHAPES.forEach { shape ->
                        AidenBotShapeChoice(
                            shape = shape,
                            tint = selection.color,
                            selected = selection.shape == shape,
                            onClick = { onSelect(AidenBotCharacter.withShape(selection, shape)) }
                        )
                    }
                }
            }
        }
    }
}
