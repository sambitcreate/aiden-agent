package sbtbiswas.AidenOnTheGo.features.shell

import androidx.activity.compose.BackHandler
import androidx.annotation.StringRes
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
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
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.outlined.ChatBubbleOutline
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.Devices
import androidx.compose.material.icons.outlined.Folder
import androidx.compose.material.icons.outlined.History
import androidx.compose.material.icons.outlined.Search
import androidx.compose.material.icons.outlined.SearchOff
import androidx.compose.material.icons.outlined.SmartToy
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotCanonicalAvatarView
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarView
import sbtbiswas.AidenOnTheGo.models.AidenInboxDuration
import sbtbiswas.AidenOnTheGo.models.AidenRecentSearchesStore
import sbtbiswas.AidenOnTheGo.models.AidenSearchCategory
import sbtbiswas.AidenOnTheGo.models.AidenSearchEngine
import sbtbiswas.AidenOnTheGo.models.AidenSearchIndexInput
import sbtbiswas.AidenOnTheGo.models.AidenSearchResult
import sbtbiswas.AidenOnTheGo.models.AidenSearchScope
import sbtbiswas.AidenOnTheGo.ui.theme.AidenEmptyState
import sbtbiswas.AidenOnTheGo.ui.theme.AidenGroupCard
import sbtbiswas.AidenOnTheGo.ui.theme.AidenReadableMaxWidth
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress
import java.time.Duration
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.TextStyle
import java.time.temporal.ChronoUnit
import java.util.Locale

const val AidenSearchBackTag = "aiden.search.back"
const val AidenSearchFieldTag = "aiden.search.field"
const val AidenSearchRecentsTag = "aiden.search.recents"
const val AidenSearchResultsTag = "aiden.search.results"

private val AidenSearchMaxWidth = 640.dp

/** Resolves a Bot result's avatar from a host-scoped (`"$instanceId:$botId"` / `result.key`) or id map. */
internal fun aidenSearchBotAvatar(
    result: AidenSearchResult.BotResult,
    botAvatars: Map<String, AidenBotAvatarView>
): AidenBotAvatarView? =
    botAvatars["${result.instanceId}:${result.botId}"]
        ?: botAvatars[result.key]
        ?: botAvatars[result.botId]

/**
 * Full-screen cross-machine Search. It keeps the query and scope in saveable state,
 * records submitted queries in [recentSearchesStore], and hands a tapped result to
 * [onOpenResult]. Callers close the page in [onOpenResult] just as on iOS.
 */
@Composable
fun AidenSearchScreen(
    index: AidenSearchIndexInput,
    recentSearchesStore: AidenRecentSearchesStore,
    onOpenResult: (AidenSearchResult) -> Unit,
    onBack: () -> Unit,
    modifier: Modifier = Modifier,
    initialQuery: String = "",
    initialScope: AidenSearchScope = AidenSearchScope.ALL,
    botAvatars: Map<String, AidenBotAvatarView> = emptyMap(),
    coordinator: AidenRemoteCoordinator? = null
) {
    var query by rememberSaveable { mutableStateOf(initialQuery) }
    var scope by rememberSaveable { mutableStateOf(initialScope) }
    val recentSearches by recentSearchesStore.recentSearches.collectAsStateWithLifecycle()
    val coroutineScope = rememberCoroutineScope()

    AidenSearchContent(
        query = query,
        onQueryChange = { query = it },
        scope = scope,
        onScopeChange = { scope = it },
        index = index,
        recentSearches = recentSearches,
        onSelectRecent = { query = it },
        onRemoveRecent = { item -> coroutineScope.launch { recentSearchesStore.remove(item) } },
        onClearRecent = { coroutineScope.launch { recentSearchesStore.clear() } },
        onSubmitQuery = { value -> coroutineScope.launch { recentSearchesStore.add(value) } },
        onOpenResult = { result ->
            coroutineScope.launch { recentSearchesStore.add(query) }
            onOpenResult(result)
        },
        onBack = onBack,
        botAvatars = botAvatars,
        coordinator = coordinator,
        modifier = modifier
    )
}

/**
 * The search page with hoisted query and scope, so a shell can keep the query alive
 * across folds and page transitions.
 */
@Composable
fun AidenSearchContent(
    query: String,
    onQueryChange: (String) -> Unit,
    scope: AidenSearchScope,
    onScopeChange: (AidenSearchScope) -> Unit,
    index: AidenSearchIndexInput,
    recentSearches: List<String>,
    onSelectRecent: (String) -> Unit,
    onRemoveRecent: (String) -> Unit,
    onClearRecent: () -> Unit,
    onOpenResult: (AidenSearchResult) -> Unit,
    onBack: () -> Unit,
    modifier: Modifier = Modifier,
    onSubmitQuery: (String) -> Unit = {},
    botAvatars: Map<String, AidenBotAvatarView> = emptyMap(),
    coordinator: AidenRemoteCoordinator? = null
) {
    val palette = AidenTheme.palette
    val trimmedQuery = query.trim()
    val focusRequester = remember { FocusRequester() }
    val focusManager = LocalFocusManager.current
    val keyboardController = LocalSoftwareKeyboardController.current
    val dismissKeyboardOnDrag = remember(focusManager, keyboardController) {
        object : NestedScrollConnection {
            override fun onPreScroll(available: Offset, source: NestedScrollSource): Offset {
                if (source == NestedScrollSource.UserInput && available.y != 0f) {
                    keyboardController?.hide()
                    focusManager.clearFocus()
                }
                return Offset.Zero
            }
        }
    }
    val searchLabel = stringResource(R.string.search_field_label)
    val results = remember(trimmedQuery, scope, index) {
        AidenSearchEngine.search(trimmedQuery, scope, index)
    }

    BackHandler(onBack = onBack)

    LaunchedEffect(Unit) {
        // After the first frame, so the keyboard rises with the page.
        withFrameNanos { }
        focusRequester.requestFocus()
    }

    Box(
        modifier = modifier
            .fillMaxSize()
            .background(palette.canvas)
            .statusBarsPadding()
            .navigationBarsPadding()
            .imePadding()
    ) {
        Column(
            modifier = Modifier
                .align(Alignment.TopCenter)
                .fillMaxHeight()
                .widthIn(max = minOf(AidenReadableMaxWidth, AidenSearchMaxWidth))
                .fillMaxWidth()
                .padding(top = 8.dp)
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = AidenUi.ScreenGutter)
            ) {
                val backInteraction = remember { MutableInteractionSource() }
                Surface(
                    onClick = onBack,
                    shape = CircleShape,
                    color = palette.raised,
                    shadowElevation = 2.dp,
                    interactionSource = backInteraction,
                    modifier = Modifier
                        .size(48.dp)
                        .tactilePress(backInteraction, targetScale = 0.92f)
                        .testTag(AidenSearchBackTag)
                ) {
                    Box(contentAlignment = Alignment.Center) {
                        Icon(
                            imageVector = Icons.AutoMirrored.Filled.ArrowBack,
                            contentDescription = stringResource(R.string.action_back),
                            tint = palette.foreground,
                            modifier = Modifier.size(22.dp)
                        )
                    }
                }
                Surface(
                    shape = CircleShape,
                    color = palette.foreground.copy(alpha = 0.06f),
                    modifier = Modifier
                        .weight(1f)
                        .heightIn(min = 48.dp)
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = 48.dp)
                            .padding(start = 16.dp, top = 4.dp, bottom = 4.dp)
                    ) {
                        Icon(
                            imageVector = Icons.Outlined.Search,
                            contentDescription = null,
                            tint = palette.secondary,
                            modifier = Modifier.size(20.dp)
                        )
                        Spacer(Modifier.width(10.dp))
                        BasicTextField(
                            value = query,
                            onValueChange = onQueryChange,
                            singleLine = true,
                            textStyle = MaterialTheme.typography.bodyLarge.copy(color = palette.foreground),
                            cursorBrush = SolidColor(palette.accent),
                            keyboardOptions = KeyboardOptions(
                                imeAction = ImeAction.Search,
                                autoCorrectEnabled = false
                            ),
                            keyboardActions = KeyboardActions(onSearch = {
                                if (trimmedQuery.isNotEmpty()) onSubmitQuery(trimmedQuery)
                                focusManager.clearFocus()
                            }),
                            decorationBox = { innerTextField ->
                                Box(contentAlignment = Alignment.CenterStart) {
                                    if (query.isEmpty()) {
                                        Text(
                                            text = stringResource(R.string.search_field_placeholder),
                                            style = MaterialTheme.typography.bodyLarge,
                                            color = palette.secondary,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis
                                        )
                                    }
                                    innerTextField()
                                }
                            },
                            modifier = Modifier
                                .weight(1f)
                                .focusRequester(focusRequester)
                                .testTag(AidenSearchFieldTag)
                                .semantics { contentDescription = searchLabel }
                        )
                        if (query.isNotEmpty()) {
                            IconButton(
                                onClick = {
                                    onQueryChange("")
                                    focusRequester.requestFocus()
                                },
                                modifier = Modifier.size(48.dp)
                            ) {
                                Icon(
                                    imageVector = Icons.Outlined.Close,
                                    contentDescription = stringResource(R.string.action_clear_search),
                                    tint = palette.secondary,
                                    modifier = Modifier.size(20.dp)
                                )
                            }
                        } else {
                            Spacer(Modifier.width(12.dp))
                        }
                    }
                }
            }
            Spacer(Modifier.height(12.dp))
            AidenSearchScopeBar(
                selected = scope,
                onSelect = onScopeChange
            )
            Spacer(Modifier.height(8.dp))
            if (trimmedQuery.isEmpty()) {
                AidenRecentSearchesList(
                    recentSearches = recentSearches,
                    onSelect = onSelectRecent,
                    onRemove = onRemoveRecent,
                    onClear = onClearRecent,
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f)
                        .nestedScroll(dismissKeyboardOnDrag)
                )
            } else {
                AidenSearchResultsList(
                    query = trimmedQuery,
                    scope = scope,
                    results = results,
                    showMachineAttribution = index.hasMultipleMachines,
                    botAvatars = botAvatars,
                    coordinator = coordinator,
                    onOpenResult = onOpenResult,
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f)
                        .nestedScroll(dismissKeyboardOnDrag)
                )
            }
        }
    }
}

@Composable
private fun AidenSearchScopeBar(
    selected: AidenSearchScope,
    onSelect: (AidenSearchScope) -> Unit
) {
    val palette = AidenTheme.palette
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .horizontalScroll(rememberScrollState())
            .padding(horizontal = AidenUi.ScreenGutter)
            .selectableGroup(),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically
    ) {
        AidenSearchScope.entries.forEach { scope ->
            val isSelected = scope == selected
            val fill = if (isSelected) palette.accentFill.fill else palette.foreground.copy(alpha = 0.06f)
            val ink = if (isSelected) palette.accentFill.content else palette.foreground
            Surface(
                shape = CircleShape,
                color = fill,
                modifier = Modifier
                    .heightIn(min = AidenUi.MinimumTouchTarget)
                    .selectable(
                        selected = isSelected,
                        role = Role.Tab,
                        onClick = { onSelect(scope) }
                    )
                    .testTag("aiden.search.scope.${scope.name.lowercase(Locale.ROOT)}")
            ) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .heightIn(min = AidenUi.MinimumTouchTarget)
                        .padding(horizontal = 16.dp)
                ) {
                    Text(
                        text = stringResource(scope.labelRes),
                        style = MaterialTheme.typography.labelLarge,
                        fontWeight = if (isSelected) FontWeight.SemiBold else FontWeight.Medium,
                        color = ink,
                        maxLines = 1
                    )
                }
            }
        }
    }
}

@Composable
private fun AidenRecentSearchesList(
    recentSearches: List<String>,
    onSelect: (String) -> Unit,
    onRemove: (String) -> Unit,
    onClear: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    if (recentSearches.isEmpty()) {
        Column(
            modifier = modifier.verticalScroll(rememberScrollState()),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.Center
        ) {
            AidenEmptyState(
                icon = Icons.Outlined.Search,
                title = stringResource(R.string.search_recent_empty_title),
                body = stringResource(R.string.search_recent_empty_body)
            )
        }
        return
    }
    LazyColumn(
        modifier = modifier.testTag(AidenSearchRecentsTag),
        contentPadding = PaddingValues(
            start = AidenUi.ScreenGutter,
            end = AidenUi.ScreenGutter,
            top = 4.dp,
            bottom = 24.dp
        ),
        verticalArrangement = Arrangement.spacedBy(8.dp)
    ) {
        item(key = "recent-header") {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.fillMaxWidth()
            ) {
                Text(
                    text = stringResource(R.string.search_recent_title),
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.secondary,
                    modifier = Modifier
                        .weight(1f)
                        .semantics { heading() }
                )
                TextButton(
                    onClick = onClear,
                    modifier = Modifier.heightIn(min = AidenUi.MinimumTouchTarget)
                ) {
                    Text(
                        text = stringResource(R.string.search_recent_clear_all),
                        style = MaterialTheme.typography.labelLarge,
                        color = palette.accentText
                    )
                }
            }
        }
        itemsIndexed(
            items = recentSearches,
            key = { _, item -> item.lowercase(Locale.ROOT) }
        ) { _, item ->
            AidenRecentSearchRow(
                query = item,
                onClick = { onSelect(item) },
                onRemove = { onRemove(item) }
            )
        }
    }
}

@Composable
private fun AidenRecentSearchRow(
    query: String,
    onClick: () -> Unit,
    onRemove: () -> Unit
) {
    val palette = AidenTheme.palette
    Surface(
        shape = MaterialTheme.shapes.large,
        color = palette.raised,
        modifier = Modifier.fillMaxWidth()
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = 56.dp)
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier
                    .weight(1f)
                    .clickable(role = Role.Button, onClick = onClick)
                    .padding(start = 16.dp, top = 14.dp, bottom = 14.dp)
            ) {
                Icon(
                    imageVector = Icons.Outlined.History,
                    contentDescription = null,
                    tint = palette.secondary,
                    modifier = Modifier.size(20.dp)
                )
                Spacer(Modifier.width(12.dp))
                Text(
                    text = query,
                    style = MaterialTheme.typography.bodyLarge,
                    color = palette.foreground,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }
            IconButton(
                onClick = onRemove,
                modifier = Modifier.size(AidenUi.MinimumTouchTarget)
            ) {
                Icon(
                    imageVector = Icons.Outlined.Close,
                    contentDescription = stringResource(R.string.search_recent_remove, query),
                    tint = palette.secondary,
                    modifier = Modifier.size(20.dp)
                )
            }
        }
    }
}

@Composable
private fun AidenSearchResultsList(
    query: String,
    scope: AidenSearchScope,
    results: List<AidenSearchResult>,
    showMachineAttribution: Boolean,
    botAvatars: Map<String, AidenBotAvatarView>,
    coordinator: AidenRemoteCoordinator?,
    onOpenResult: (AidenSearchResult) -> Unit,
    modifier: Modifier = Modifier
) {
    if (results.isEmpty()) {
        Column(
            modifier = modifier.verticalScroll(rememberScrollState()),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.Center
        ) {
            AidenEmptyState(
                icon = Icons.Outlined.SearchOff,
                title = stringResource(R.string.search_no_results_title, query),
                body = stringResource(scope.emptyBodyRes)
            )
        }
        return
    }

    val palette = AidenTheme.palette
    val now = remember { Instant.now() }
    val grouped = remember(results) {
        AidenSearchCategory.entries.mapNotNull { category ->
            val items = results.filter { it.category == category }
            if (items.isEmpty()) null else category to items
        }
    }
    LazyColumn(
        modifier = modifier.testTag(AidenSearchResultsTag),
        contentPadding = PaddingValues(
            start = AidenUi.ScreenGutter,
            end = AidenUi.ScreenGutter,
            top = 4.dp,
            bottom = 24.dp
        ),
        verticalArrangement = Arrangement.spacedBy(AidenShape.GroupGap)
    ) {
        grouped.forEachIndexed { sectionIndex, (category, items) ->
            item(key = "header-${category.name}") {
                Text(
                    text = stringResource(category.labelRes),
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.secondary,
                    modifier = Modifier
                        .padding(top = if (sectionIndex == 0) 4.dp else 14.dp, bottom = 6.dp)
                        .semantics { heading() }
                )
            }
            itemsIndexed(
                items = items,
                key = { _, result -> result.key }
            ) { index, result ->
                val showMachine = showMachineAttribution && category != AidenSearchCategory.MACHINE
                val botAvatar = (result as? AidenSearchResult.BotResult)?.let { botResult ->
                    aidenSearchBotAvatar(botResult, botAvatars)
                }
                AidenSearchResultRow(
                    result = result,
                    index = index,
                    count = items.size,
                    showMachineAttribution = showMachine,
                    botAvatar = botAvatar,
                    coordinator = coordinator,
                    now = now,
                    onClick = { onOpenResult(result) }
                )
            }
        }
    }
}

@Composable
private fun AidenSearchResultRow(
    result: AidenSearchResult,
    index: Int,
    count: Int,
    showMachineAttribution: Boolean,
    botAvatar: AidenBotAvatarView?,
    coordinator: AidenRemoteCoordinator?,
    now: Instant,
    onClick: () -> Unit
) {
    val palette = AidenTheme.palette
    val kindLabel = stringResource(result.category.kindRes)
    val accessibilityLabel = when {
        result.category == AidenSearchCategory.MACHINE -> if (result.isOnline) {
            stringResource(R.string.search_result_accessible_no_machine, result.title, kindLabel)
        } else {
            stringResource(R.string.search_result_accessible_no_machine_offline, result.title, kindLabel)
        }
        showMachineAttribution && result.machineName.isNotBlank() -> if (result.isOnline) {
            stringResource(R.string.search_result_accessible, result.title, kindLabel, result.machineName)
        } else {
            stringResource(R.string.search_result_accessible_offline, result.title, kindLabel, result.machineName)
        }
        else -> if (result.isOnline) {
            stringResource(R.string.search_result_accessible_no_machine, result.title, kindLabel)
        } else {
            stringResource(R.string.search_result_accessible_no_machine_offline, result.title, kindLabel)
        }
    }
    val detailParts = buildList {
        result.subtitle?.takeIf { it.isNotBlank() }?.let(::add)
        if (!result.isOnline) add(stringResource(R.string.search_result_offline))
    }
    AidenGroupCard(
        index = index,
        count = count,
        onClick = onClick,
        containerColor = palette.raised,
        contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        modifier = Modifier.semantics { contentDescription = accessibilityLabel }
    ) {
        if (result is AidenSearchResult.BotResult && botAvatar != null) {
            AidenBotCanonicalAvatarView(
                avatar = botAvatar,
                botId = result.botId,
                coordinator = coordinator,
                name = result.title,
                size = 36.dp,
                modifier = Modifier.clearAndSetSemantics {}
            )
        } else {
            Surface(
                shape = CircleShape,
                color = palette.foreground.copy(alpha = 0.06f),
                modifier = Modifier.size(36.dp)
            ) {
                Box(contentAlignment = Alignment.Center) {
                    Icon(
                        imageVector = result.category.icon,
                        contentDescription = null,
                        tint = palette.secondary,
                        modifier = Modifier.size(20.dp)
                    )
                }
            }
        }
        Column(
            modifier = Modifier
                .weight(1f)
                .clearAndSetSemantics { }
        ) {
            Text(
                text = highlightedTitle(result.title, result.highlightRange, palette),
                style = MaterialTheme.typography.bodyLarge,
                color = palette.foreground,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis
            )
            if (showMachineAttribution && result.machineName.isNotBlank()) {
                Spacer(Modifier.height(3.dp))
                AidenMachineBadge(name = result.machineName)
            }
            if (detailParts.isNotEmpty()) {
                Spacer(Modifier.height(2.dp))
                Text(
                    text = detailParts.joinToString(" · "),
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.secondary,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis
                )
            }
        }
        result.updatedAt?.let { updatedAt ->
            Text(
                text = aidenSearchTimeText(updatedAt, now),
                style = MaterialTheme.typography.labelMedium,
                color = palette.secondary,
                maxLines = 1,
                modifier = Modifier.clearAndSetSemantics { }
            )
        }
    }
}

@Composable
private fun AidenMachineBadge(name: String) {
    val palette = AidenTheme.palette
    Surface(
        shape = CircleShape,
        color = palette.foreground.copy(alpha = 0.06f)
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.padding(horizontal = 8.dp, vertical = 3.dp)
        ) {
            Icon(
                imageVector = Icons.Outlined.Devices,
                contentDescription = null,
                tint = palette.secondary,
                modifier = Modifier.size(12.dp)
            )
            Spacer(Modifier.width(4.dp))
            Text(
                text = name,
                style = MaterialTheme.typography.labelSmall,
                color = palette.secondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
        }
    }
}

private fun highlightedTitle(
    title: String,
    highlightRange: IntRange?,
    palette: AidenPalette
): AnnotatedString = buildAnnotatedString {
    if (highlightRange == null) {
        append(title)
        return@buildAnnotatedString
    }
    val start = highlightRange.first.coerceIn(0, title.length)
    val endExclusive = (highlightRange.last + 1).coerceIn(start, title.length)
    if (endExclusive <= start) {
        append(title)
        return@buildAnnotatedString
    }
    append(title.substring(0, start))
    withStyle(
        SpanStyle(
            fontWeight = FontWeight.SemiBold,
            color = palette.accentText,
            background = palette.accent.copy(alpha = 0.12f)
        )
    ) {
        append(title.substring(start, endExclusive))
    }
    append(title.substring(endExclusive))
}

private fun aidenSearchTimeText(updatedAt: Instant, now: Instant): String {
    val seconds = Duration.between(updatedAt, now).seconds
    if (seconds < 86_400) return AidenInboxDuration.text(updatedAt, now)
    val zone = ZoneId.systemDefault()
    val date = updatedAt.atZone(zone).toLocalDate()
    val today = now.atZone(zone).toLocalDate()
    val days = ChronoUnit.DAYS.between(date, today)
    val locale = Locale.getDefault()
    return when {
        days < 7 -> date.dayOfWeek.getDisplayName(TextStyle.SHORT, locale)
        date.year == today.year -> date.format(DateTimeFormatter.ofPattern("MMM d", locale))
        else -> date.format(DateTimeFormatter.ofPattern("MMM d, yyyy", locale))
    }
}

@get:StringRes
private val AidenSearchScope.labelRes: Int
    get() = when (this) {
        AidenSearchScope.ALL -> R.string.search_scope_all
        AidenSearchScope.CHATS -> R.string.search_scope_chats
        AidenSearchScope.BOTS -> R.string.search_scope_bots
        AidenSearchScope.WORKSPACES -> R.string.search_scope_workspaces
        AidenSearchScope.MACHINES -> R.string.search_scope_machines
    }

@get:StringRes
private val AidenSearchScope.emptyBodyRes: Int
    get() = when (this) {
        AidenSearchScope.ALL -> R.string.search_no_results_body_all
        AidenSearchScope.CHATS -> R.string.search_no_results_body_chats
        AidenSearchScope.BOTS -> R.string.search_no_results_body_bots
        AidenSearchScope.WORKSPACES -> R.string.search_no_results_body_workspaces
        AidenSearchScope.MACHINES -> R.string.search_no_results_body_machines
    }

@get:StringRes
private val AidenSearchCategory.labelRes: Int
    get() = when (this) {
        AidenSearchCategory.CHAT -> R.string.search_category_chats
        AidenSearchCategory.BOT -> R.string.search_category_bots
        AidenSearchCategory.WORKSPACE -> R.string.search_category_workspaces
        AidenSearchCategory.MACHINE -> R.string.search_category_machines
    }

@get:StringRes
private val AidenSearchCategory.kindRes: Int
    get() = when (this) {
        AidenSearchCategory.CHAT -> R.string.search_result_kind_chat
        AidenSearchCategory.BOT -> R.string.search_result_kind_bot
        AidenSearchCategory.WORKSPACE -> R.string.search_result_kind_workspace
        AidenSearchCategory.MACHINE -> R.string.search_result_kind_machine
    }

private val AidenSearchCategory.icon
    get() = when (this) {
        AidenSearchCategory.CHAT -> Icons.Outlined.ChatBubbleOutline
        AidenSearchCategory.BOT -> Icons.Outlined.SmartToy
        AidenSearchCategory.WORKSPACE -> Icons.Outlined.Folder
        AidenSearchCategory.MACHINE -> Icons.Outlined.Devices
    }
