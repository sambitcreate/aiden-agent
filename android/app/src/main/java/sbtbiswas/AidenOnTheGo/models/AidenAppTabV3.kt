package sbtbiswas.AidenOnTheGo.models

import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineFinish
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineKind
import sbtbiswas.AidenOnTheGo.persistence.AidenProductArea
import sbtbiswas.AidenOnTheGo.persistence.AidenProductNavigationStore
import java.io.File
import java.nio.file.AtomicMoveNotSupportedException
import java.nio.file.Files
import java.nio.file.StandardCopyOption

/**
 * The shell's four navigation areas, matching iOS
 * `AidenAppNavigation.swift`'s `AidenAppTab`.
 *
 * The bar shows three of them ([barTabs]): Chats, Bots and Workspaces. `INBOX` is
 * the Chats tab's Inbox filter: it keeps its own list and stack, so switching the
 * filter is instant, but it is reached from the Chats tab and never sits on the
 * bar ([barTab] maps it to [CHATS]).
 */
@Serializable
enum class AidenAppTabV3(val wireValue: String) {
    @SerialName("chats")
    CHATS("chats"),

    @SerialName("bots")
    BOTS("bots"),

    @SerialName("workspaces")
    WORKSPACES("workspaces"),

    @SerialName("inbox")
    INBOX("inbox");

    /** The bar tab this area sits under: the Inbox filter is the Chats tab. */
    val barTab: AidenAppTabV3
        get() = if (this == INBOX) CHATS else this

    companion object {
        /** The tabs drawn on the bottom dock, in order. */
        val barTabs: List<AidenAppTabV3> = listOf(CHATS, BOTS, WORKSPACES)

        /** The tabs drawn as a list beside a detail at regular width: all four. */
        val listTabs: List<AidenAppTabV3> = entries

        /** Reads a saved wire value, returning null for a tab this build doesn't know. */
        fun fromWireValue(value: String?): AidenAppTabV3? =
            entries.firstOrNull { it.wireValue == value }
    }
}

/** The kinds of navigation destination saved in a v3 per-tab path. */
@Serializable
enum class AidenRouteKindV3(val wireValue: String) {
    @SerialName("chat")
    CHAT("chat"),

    @SerialName("bot")
    BOT("bot"),

    @SerialName("workspace")
    WORKSPACE("workspace"),

    @SerialName("fork")
    FORK("fork"),

    @SerialName("machines")
    MACHINES("machines"),

    @SerialName("machine")
    MACHINE("machine"),

    @SerialName("settings")
    SETTINGS("settings"),

    @SerialName("appearance")
    APPEARANCE("appearance"),

    @SerialName("scheduled")
    SCHEDULED("scheduled"),

    @SerialName("usage")
    USAGE("usage"),

    @SerialName("catch-up-finished")
    CATCH_UP_FINISHED("catch-up-finished");

    companion object {
        fun fromWireValue(value: String?): AidenRouteKindV3? =
            entries.firstOrNull { it.wireValue == value }
    }
}

/**
 * A route in one of the shell's per-tab stacks, ported from iOS
 * `AidenAppRoute` (`AidenAppNavigation.swift`). Host-scoped routes carry the
 * pairing's `instanceId` and `deviceId`, so re-pairing a machine starts clean
 * and unpairing prunes every route that belonged to the old pairing.
 *
 * A flat, tolerant [Serializable] shape keeps the JSON readable and makes a
 * route kind from a later build cost only that one route. [kind] is the only
 * required value; [isValid] rejects routes that lack the ids their kind needs.
 */
@Serializable
data class AidenAppRouteV3(
    val kind: AidenRouteKindV3,
    val instanceId: String? = null,
    val deviceId: String? = null,
    val objectId: String? = null,
    /** The chat a fork was started from, for a fork route only. */
    val sourceObjectId: String? = null
) {
    /** The tab whose stack holds this route when it is opened on its own. */
    val ownTab: AidenAppTabV3?
        get() = when (kind) {
            AidenRouteKindV3.CHAT, AidenRouteKindV3.FORK -> AidenAppTabV3.CHATS
            AidenRouteKindV3.BOT -> AidenAppTabV3.BOTS
            AidenRouteKindV3.WORKSPACE -> AidenAppTabV3.WORKSPACES
            AidenRouteKindV3.CATCH_UP_FINISHED -> AidenAppTabV3.INBOX
            AidenRouteKindV3.MACHINES,
            AidenRouteKindV3.MACHINE,
            AidenRouteKindV3.SETTINGS,
            AidenRouteKindV3.APPEARANCE,
            AidenRouteKindV3.SCHEDULED,
            AidenRouteKindV3.USAGE -> null
        }

    /** True for a chat, fork or Bot: a row the Inbox list can select. */
    val isConversation: Boolean
        get() = kind == AidenRouteKindV3.CHAT || kind == AidenRouteKindV3.FORK || kind == AidenRouteKindV3.BOT

    /** The chat this route shows, a fork's included. */
    val chatObjectId: String?
        get() = if (kind == AidenRouteKindV3.CHAT || kind == AidenRouteKindV3.FORK) objectId else null

    /**
     * Stable identity of the screen this route draws. A fork and its chat are
     * the same screen, so one conversation never has two screens.
     */
    val screenKey: String
        get() = when (kind) {
            AidenRouteKindV3.CHAT, AidenRouteKindV3.FORK ->
                "chat|${instanceId.orEmpty()}|${deviceId.orEmpty()}|${objectId.orEmpty()}"
            AidenRouteKindV3.BOT -> "bot|${instanceId.orEmpty()}|${deviceId.orEmpty()}|${objectId.orEmpty()}"
            AidenRouteKindV3.WORKSPACE ->
                "workspace|${instanceId.orEmpty()}|${deviceId.orEmpty()}|${objectId.orEmpty()}"
            AidenRouteKindV3.MACHINES -> "machines"
            AidenRouteKindV3.MACHINE -> "machine|${instanceId.orEmpty()}"
            AidenRouteKindV3.SETTINGS -> "settings"
            AidenRouteKindV3.APPEARANCE -> "appearance"
            AidenRouteKindV3.SCHEDULED -> "scheduled"
            AidenRouteKindV3.USAGE -> "usage"
            AidenRouteKindV3.CATCH_UP_FINISHED -> "catch-up-finished"
        }

    /** True when this route carries every id its kind needs. */
    fun isValid(): Boolean = when (kind) {
        AidenRouteKindV3.CHAT, AidenRouteKindV3.BOT, AidenRouteKindV3.WORKSPACE ->
            isSafeId(instanceId) && isSafeId(deviceId) && isSafeId(objectId)
        AidenRouteKindV3.FORK ->
            isSafeId(instanceId) && isSafeId(deviceId) && isSafeId(objectId) && isSafeId(sourceObjectId)
        AidenRouteKindV3.MACHINE -> isSafeId(instanceId)
        AidenRouteKindV3.MACHINES,
        AidenRouteKindV3.SETTINGS,
        AidenRouteKindV3.APPEARANCE,
        AidenRouteKindV3.SCHEDULED,
        AidenRouteKindV3.USAGE,
        AidenRouteKindV3.CATCH_UP_FINISHED -> true
    }

    /** False for a route to a machine that's gone, or to an older pairing of it. */
    fun isReachable(installations: List<AidenInstallation>): Boolean = when (kind) {
        AidenRouteKindV3.CHAT, AidenRouteKindV3.BOT, AidenRouteKindV3.WORKSPACE, AidenRouteKindV3.FORK ->
            installations.any { it.id == instanceId && it.deviceId == deviceId }
        AidenRouteKindV3.MACHINE -> installations.any { it.id == instanceId }
        AidenRouteKindV3.MACHINES,
        AidenRouteKindV3.SETTINGS,
        AidenRouteKindV3.APPEARANCE,
        AidenRouteKindV3.SCHEDULED,
        AidenRouteKindV3.USAGE,
        AidenRouteKindV3.CATCH_UP_FINISHED -> true
    }

    /** True for a route that belongs to the machine with [instanceId]. */
    fun belongsTo(instanceId: String): Boolean = when (kind) {
        AidenRouteKindV3.CHAT,
        AidenRouteKindV3.BOT,
        AidenRouteKindV3.WORKSPACE,
        AidenRouteKindV3.FORK,
        AidenRouteKindV3.MACHINE -> this.instanceId == instanceId
        AidenRouteKindV3.MACHINES,
        AidenRouteKindV3.SETTINGS,
        AidenRouteKindV3.APPEARANCE,
        AidenRouteKindV3.SCHEDULED,
        AidenRouteKindV3.USAGE,
        AidenRouteKindV3.CATCH_UP_FINISHED -> false
    }

    companion object {
        const val MAX_ID_LENGTH = 160

        fun chat(instanceId: String, deviceId: String, chatId: String): AidenAppRouteV3 =
            AidenAppRouteV3(
                kind = AidenRouteKindV3.CHAT,
                instanceId = instanceId,
                deviceId = deviceId,
                objectId = chatId
            )

        fun bot(instanceId: String, deviceId: String, botId: String): AidenAppRouteV3 =
            AidenAppRouteV3(
                kind = AidenRouteKindV3.BOT,
                instanceId = instanceId,
                deviceId = deviceId,
                objectId = botId
            )

        fun workspace(instanceId: String, deviceId: String, workspaceId: String): AidenAppRouteV3 =
            AidenAppRouteV3(
                kind = AidenRouteKindV3.WORKSPACE,
                instanceId = instanceId,
                deviceId = deviceId,
                objectId = workspaceId
            )

        fun fork(
            instanceId: String,
            deviceId: String,
            chatId: String,
            sourceChatId: String
        ): AidenAppRouteV3 = AidenAppRouteV3(
            kind = AidenRouteKindV3.FORK,
            instanceId = instanceId,
            deviceId = deviceId,
            objectId = chatId,
            sourceObjectId = sourceChatId
        )

        fun machine(instanceId: String): AidenAppRouteV3 =
            AidenAppRouteV3(kind = AidenRouteKindV3.MACHINE, instanceId = instanceId)

        val machines: AidenAppRouteV3 = AidenAppRouteV3(kind = AidenRouteKindV3.MACHINES)
        val settings: AidenAppRouteV3 = AidenAppRouteV3(kind = AidenRouteKindV3.SETTINGS)
        val appearance: AidenAppRouteV3 = AidenAppRouteV3(kind = AidenRouteKindV3.APPEARANCE)
        val scheduled: AidenAppRouteV3 = AidenAppRouteV3(kind = AidenRouteKindV3.SCHEDULED)
        val usage: AidenAppRouteV3 = AidenAppRouteV3(kind = AidenRouteKindV3.USAGE)
        val catchUpFinished: AidenAppRouteV3 = AidenAppRouteV3(kind = AidenRouteKindV3.CATCH_UP_FINISHED)

        internal fun isSafeId(value: String?): Boolean =
            !value.isNullOrEmpty() &&
                value.length <= MAX_ID_LENGTH &&
                value.none { it.isISOControl() }

        /**
         * `<n>:<instance><n>:<device><n>:<object>` with UTF-8 byte-length prefixes,
         * the same unambiguous storage key shape iOS `AidenHostObjectID.storageKey`
         * uses for a machine's saved per-tab path.
         */
        fun storageKey(instanceId: String, deviceId: String, objectId: String): String =
            listOf(instanceId, deviceId, objectId).joinToString(separator = "") { segment ->
                "${segment.toByteArray(Charsets.UTF_8).size}:$segment"
            }
    }
}

/** What kind of destination one recent item represents in the dock recents popover. */
@Serializable
enum class AidenDockRecentKind {
    @SerialName("chat")
    CHAT,

    @SerialName("bot")
    BOT,

    @SerialName("workspace")
    WORKSPACE
}

/**
 * One recent destination row for the drawer and the dock's recents popover.
 * The id is the host-scoped destination id; [machineName] names the computer it
 * lives on so rows across connected Macs stay distinct.
 */
@Serializable
data class AidenDockRecentItem(
    val id: String,
    val title: String,
    val subtitle: String? = null,
    val isBot: Boolean = false,
    val instanceId: String,
    val machineName: String? = null,
    val kind: AidenDockRecentKind? = null,
    val isRunning: Boolean = false,
    val needsYou: Boolean = false,
    val isOnline: Boolean = true,
    val botAvatar: AidenBotSemanticAvatar? = null
) {
    /** Effective item kind, inferring BOT/CHAT from [isBot] when [kind] is omitted. */
    val resolvedKind: AidenDockRecentKind
        get() = kind ?: if (isBot) AidenDockRecentKind.BOT else AidenDockRecentKind.CHAT

    val isWorkspace: Boolean
        get() = resolvedKind == AidenDockRecentKind.WORKSPACE

    fun isValid(): Boolean = id.isNotBlank() && id.length <= 300 && title.length <= 300

    fun bounded(): AidenDockRecentItem = copy(
        id = id.take(300),
        title = title.take(300),
        subtitle = subtitle?.take(300),
        instanceId = instanceId.take(AidenAppRouteV3.MAX_ID_LENGTH),
        machineName = machineName?.take(160)
    )
}

/**
 * Pure recents rules shared by the dock popover and the persisted recent
 * destinations: deduplicate by destination id (the first entry wins, so the
 * caller's newest-first order is kept) and cap every list.
 */
object AidenDockRecents {
    /** The dock's recents popover shows at most four rows, as on iOS. */
    const val CAP = 4

    /** The drawer lists up to twelve recent chats, as on iOS. */
    const val DRAWER_LIMIT = 12

    /** Stable dedupe then cap, preserving the caller's order. */
    fun merge(items: List<AidenDockRecentItem>, cap: Int = CAP): List<AidenDockRecentItem> {
        if (cap <= 0) return emptyList()
        val seen = HashSet<String>(minOf(items.size, cap * 2))
        val result = ArrayList<AidenDockRecentItem>(minOf(items.size, cap))
        for (item in items) {
            if (!item.isValid()) continue
            if (!seen.add(item.id)) continue
            result += item.bounded()
            if (result.size == cap) break
        }
        return result
    }

    /**
     * The rows a tab's recents popover shows:
     * - Chats keeps chat rows only (omitting Bots and workspaces).
     * - Bots keeps Bot rows only.
     * - Workspaces keeps workspace rows whenever any item specifies [AidenDockRecentItem.kind].
     * - Inbox keeps chats and Bots, prioritizing rows marked [AidenDockRecentItem.needsYou].
     */
    fun forTab(
        tab: AidenAppTabV3,
        items: List<AidenDockRecentItem>,
        cap: Int = CAP
    ): List<AidenDockRecentItem> = when (tab) {
        AidenAppTabV3.CHATS -> merge(
            items.filter { it.resolvedKind == AidenDockRecentKind.CHAT },
            cap
        )
        AidenAppTabV3.BOTS -> merge(
            items.filter { it.resolvedKind == AidenDockRecentKind.BOT },
            cap
        )
        AidenAppTabV3.WORKSPACES -> if (items.any { it.kind != null }) {
            merge(items.filter { it.resolvedKind == AidenDockRecentKind.WORKSPACE }, cap)
        } else {
            merge(items, cap)
        }
        AidenAppTabV3.INBOX -> {
            val inboxItems = items.filter { it.resolvedKind != AidenDockRecentKind.WORKSPACE }
            val ordered = inboxItems.filter { it.needsYou } + inboxItems.filterNot { it.needsYou }
            merge(ordered, cap)
        }
    }
}

/**
 * One paired computer in the navigation drawer's Computers section.
 * Values are plain so the drawer redraws only for real state changes.
 */
data class AidenDrawerMachineItem(
    val instanceId: String,
    val name: String,
    val isOnline: Boolean,
    val isRevoked: Boolean = false,
    val keepAwakeActive: Boolean = false,
    val activeRunsCount: Int = 0,
    val needsYouCount: Int = 0,
    val machineKind: AidenMachineKind = AidenMachineKind.IMAC,
    val machineFinish: AidenMachineFinish = AidenMachineFinish.BLUE
)

/** Builds and normalizes the drawer's computer rows from live host state. */
object AidenDrawerMachines {
    fun build(
        installations: List<AidenInstallation>,
        onlineInstanceIds: Set<String> = emptySet(),
        revokedInstanceIds: Set<String> = emptySet(),
        keepAwakeInstanceIds: Set<String> = emptySet(),
        activeRunsByInstance: Map<String, Int> = emptyMap(),
        needsYouByInstance: Map<String, Int> = emptyMap(),
        machineKinds: Map<String, AidenMachineKind> = emptyMap(),
        machineFinishes: Map<String, AidenMachineFinish> = emptyMap()
    ): List<AidenDrawerMachineItem> = installations.mapIndexed { index, installation ->
        val revoked = installation.id in revokedInstanceIds
        val displayName = installation.name.ifBlank { installation.instanceId }
        AidenDrawerMachineItem(
            instanceId = installation.id,
            name = displayName,
            isOnline = !revoked && installation.id in onlineInstanceIds,
            isRevoked = revoked,
            keepAwakeActive = installation.id in keepAwakeInstanceIds,
            activeRunsCount = (activeRunsByInstance[installation.id] ?: 0).coerceAtLeast(0),
            needsYouCount = (needsYouByInstance[installation.id] ?: 0).coerceAtLeast(0),
            machineKind = machineKinds[installation.id]
                ?: AidenMachineKind.inferredFromDisplayName(displayName),
            machineFinish = machineFinishes[installation.id]
                ?: AidenMachineFinish.assignmentOrder[
                    index % AidenMachineFinish.assignmentOrder.size
                ]
        )
    }
}

/** The navigation drawer's plain model state, derived without touching Compose. */
data class AidenDrawerStateV3(
    val selectedTab: AidenAppTabV3 = AidenAppTabV3.CHATS,
    val needsYouCount: Int = 0,
    val machines: List<AidenDrawerMachineItem> = emptyList(),
    val recentChats: List<AidenDockRecentItem> = emptyList(),
    val usageEnabled: Boolean = true
) {
    val selectedBarTab: AidenAppTabV3 get() = selectedTab.barTab
    val inboxBadgeCount: Int get() = needsYouCount.coerceAtLeast(0)
    val hasMachines: Boolean get() = machines.isNotEmpty()
}

/**
 * iOS `AidenDrawerGeometry` (`AidenDrawerModel.swift`): where the drawer and
 * the screen it pushes aside sit while it opens. Pure numbers so a swipe, the
 * menu button and Reduce Motion share the same geometry.
 */
object AidenDrawerGeometry {
    /** Concept 03: a 330pt column on a 402pt screen. */
    const val CONCEPT_RATIO = 330f / 402f

    /** Wider than this and the column is mostly empty space (a large phone in landscape). */
    const val MAXIMUM_WIDTH = 360f

    /** The pushed screen's slice: room enough to see it and tap it closed. */
    const val MINIMUM_SLICE = 56f

    /** Points a second past which a release is a flick. */
    const val FLICK_VELOCITY = 600f

    /** How far ahead a slow release is projected, in seconds. */
    const val COAST_TIME = 0.15f

    /** The share of the column the drawer trails by when shut. */
    const val PARALLAX = 0.25f

    /** The drawer's column in a window [containerWidth] points wide, in whole points. */
    fun width(containerWidth: Float, leadingInset: Float = 0f): Float {
        val usable = containerWidth - leadingInset.coerceAtLeast(0f)
        if (usable <= 0f) return 0f
        val proportional = kotlin.math.round(usable * CONCEPT_RATIO)
        return maxOf(0f, minOf(proportional, MAXIMUM_WIDTH, usable - MINIMUM_SLICE))
    }

    /** How far the pushed screen travels to show the whole drawer. */
    fun travel(containerWidth: Float, leadingInset: Float = 0f): Float {
        val column = width(containerWidth, leadingInset)
        return if (column > 0f) column + leadingInset.coerceAtLeast(0f) else 0f
    }

    /** How open a drag leaves the drawer; `translation` is horizontal travel towards trailing. */
    fun progress(
        start: Float,
        translation: Float,
        width: Float,
        rightToLeft: Boolean = false
    ): Float {
        if (width <= 0f) return if (start > 0.5f) 1f else 0f
        val towardTrailing = if (rightToLeft) -translation else translation
        return (start + towardTrailing / width).coerceIn(0f, 1f)
    }

    /** Whether a drag let go at [progress], moving [velocity] points a second, settles open. */
    fun settlesOpen(
        progress: Float,
        velocity: Float,
        width: Float,
        rightToLeft: Boolean = false
    ): Boolean {
        val towardTrailing = if (rightToLeft) -velocity else velocity
        if (kotlin.math.abs(towardTrailing) >= FLICK_VELOCITY) return towardTrailing > 0f
        if (width <= 0f) return progress >= 0.5f
        val coasted = progress + towardTrailing * COAST_TIME / width
        return coasted >= 0.5f
    }

    /** How far the pushed screen has moved, for a full [travel]. Reduce Motion keeps it still. */
    fun contentOffset(progress: Float, travel: Float, reduceMotion: Boolean): Float =
        if (reduceMotion) 0f else travel * progress.coerceIn(0f, 1f)

    /** The drawer's own lag behind the pushed screen as it slides. */
    fun drawerOffset(progress: Float, width: Float, reduceMotion: Boolean): Float =
        if (reduceMotion) 0f else -(1f - progress.coerceIn(0f, 1f)) * width * PARALLAX
}

/**
 * The shell's saved v3 navigation state (`aiden.product-navigation.v3`), matching
 * iOS `AidenAppNavigationSnapshot`: the selected tab, each tab's own path, saved
 * per-machine paths and the recent destinations shown by the drawer and dock.
 */
@Serializable
data class AidenAppNavigationV3Snapshot(
    val tab: AidenAppTabV3 = AidenAppTabV3.CHATS,
    val chatsPath: List<AidenAppRouteV3> = emptyList(),
    val inboxPath: List<AidenAppRouteV3> = emptyList(),
    val botsPath: List<AidenAppRouteV3> = emptyList(),
    val workspacesPath: List<AidenAppRouteV3> = emptyList(),
    /** Where a machine that isn't on a tab's path had got to, by `savedPathKey`. */
    val savedPaths: Map<String, List<AidenAppRouteV3>> = emptyMap(),
    /** Recent destinations across connected Macs, deduplicated and capped. */
    val recentDestinations: List<AidenDockRecentItem> = emptyList()
) {
    val barTab: AidenAppTabV3 get() = tab.barTab

    /** The saved path of [tab]. */
    fun path(tab: AidenAppTabV3): List<AidenAppRouteV3> = when (tab) {
        AidenAppTabV3.CHATS -> chatsPath
        AidenAppTabV3.INBOX -> inboxPath
        AidenAppTabV3.BOTS -> botsPath
        AidenAppTabV3.WORKSPACES -> workspacesPath
    }

    /** This snapshot with [path] placed on [tab]. */
    fun withPath(tab: AidenAppTabV3, path: List<AidenAppRouteV3>): AidenAppNavigationV3Snapshot =
        when (tab) {
            AidenAppTabV3.CHATS -> copy(chatsPath = path)
            AidenAppTabV3.INBOX -> copy(inboxPath = path)
            AidenAppTabV3.BOTS -> copy(botsPath = path)
            AidenAppTabV3.WORKSPACES -> copy(workspacesPath = path)
        }

    /** The path saved for [installation] on [tab], if any. */
    fun savedPath(installation: AidenInstallation, tab: AidenAppTabV3): List<AidenAppRouteV3> =
        savedPaths[savedPathKey(installation, tab)] ?: emptyList()

    /** Saves [path] for [installation] on [tab] (or removes it when empty). */
    fun withSavedPath(
        installation: AidenInstallation,
        tab: AidenAppTabV3,
        path: List<AidenAppRouteV3>
    ): AidenAppNavigationV3Snapshot {
        val key = savedPathKey(installation, tab)
        return copy(
            savedPaths = if (path.isEmpty()) savedPaths - key else savedPaths + (key to path)
        )
    }

    /** This snapshot with [item] as the newest recent destination, deduplicated and capped. */
    fun withRecentDestination(
        item: AidenDockRecentItem,
        cap: Int = MAX_RECENT_DESTINATIONS
    ): AidenAppNavigationV3Snapshot {
        if (!item.isValid()) return this
        val merged = listOf(item) + recentDestinations.filter { it.id != item.id }
        return copy(recentDestinations = AidenDockRecents.merge(merged, cap))
    }

    /** Bounds everything saved so a long session or a bad file can't grow the store. */
    fun sanitized(): AidenAppNavigationV3Snapshot {
        fun cleanPath(path: List<AidenAppRouteV3>): List<AidenAppRouteV3> {
            val valid = path.filter { it.isValid() }
            if (valid.size <= MAX_PATH_DEPTH) return valid
            return listOf(valid.first()) + valid.takeLast(MAX_PATH_DEPTH - 1)
        }
        val cleanSaved = savedPaths.entries.asSequence()
            .mapNotNull { (key, value) ->
                val clean = cleanPath(value)
                if (key.isBlank() || key.length > MAX_SAVED_PATH_KEY_LENGTH || clean.isEmpty()) {
                    null
                } else {
                    key to clean
                }
            }
            .take(MAX_SAVED_PATHS)
            .toMap()
        return copy(
            chatsPath = cleanPath(chatsPath),
            inboxPath = cleanPath(inboxPath),
            botsPath = cleanPath(botsPath),
            workspacesPath = cleanPath(workspacesPath),
            savedPaths = cleanSaved,
            recentDestinations = AidenDockRecents.merge(recentDestinations, MAX_RECENT_DESTINATIONS)
        )
    }

    /**
     * Without this machine's routes. A tab it was on goes back to the last screen
     * before its first one, so Machines stays when its computer page goes; a saved
     * per-machine path with any such route goes whole.
     */
    fun removingInstance(instanceId: String): AidenAppNavigationV3Snapshot {
        fun kept(path: List<AidenAppRouteV3>): List<AidenAppRouteV3> =
            path.takeWhile { !it.belongsTo(instanceId) }
        return copy(
            chatsPath = kept(chatsPath),
            inboxPath = kept(inboxPath),
            botsPath = kept(botsPath),
            workspacesPath = kept(workspacesPath),
            savedPaths = savedPaths.filterValues { path -> path.none { it.belongsTo(instanceId) } },
            recentDestinations = recentDestinations.filter { it.instanceId != instanceId }
        ).sanitized()
    }

    /** Without routes to machines that are no longer paired (or an older pairing of one). */
    fun droppingRoutes(outside: List<AidenInstallation>): AidenAppNavigationV3Snapshot {
        if (outside.isEmpty()) return this
        fun reachable(path: List<AidenAppRouteV3>): List<AidenAppRouteV3> =
            path.takeWhile { it.isReachable(outside) }
        return copy(
            chatsPath = reachable(chatsPath),
            inboxPath = reachable(inboxPath),
            botsPath = reachable(botsPath),
            workspacesPath = reachable(workspacesPath),
            savedPaths = savedPaths.filterValues { path -> path.all { it.isReachable(outside) } }
        ).sanitized()
    }

    companion object {
        const val MAX_PATH_DEPTH = 16
        const val MAX_SAVED_PATHS = 64
        const val MAX_SAVED_PATH_KEY_LENGTH = 512
        const val MAX_RECENT_DESTINATIONS = AidenDockRecents.DRAWER_LIMIT

        /** `<n>:<instance><n>:<device><n>:<tab>`, the pairing's path key for one tab. */
        fun savedPathKey(installation: AidenInstallation, tab: AidenAppTabV3): String =
            AidenAppRouteV3.storageKey(
                instanceId = installation.instanceId,
                deviceId = installation.deviceId,
                objectId = tab.wireValue
            )

        fun savedPaths(
            installation: AidenInstallation,
            tab: AidenAppTabV3,
            path: List<AidenAppRouteV3>
        ): Map<String, List<AidenAppRouteV3>> =
            if (path.isEmpty()) emptyMap() else mapOf(savedPathKey(installation, tab) to path)
    }
}

/**
 * Persists [AidenAppNavigationV3Snapshot] in `aiden.product-navigation.v3.json`.
 *
 * All disk IO runs off the main thread through [ioDispatcher] (`Dispatchers.IO`
 * by default); constructing the store touches no files. The file is capped at
 * [MAX_SNAPSHOT_BYTES], every structural list is bounded, and a corrupt or
 * oversized file returns an empty snapshot instead of crashing or writing.
 *
 * When no v3 file exists, [load] migrates what the v1 [AidenProductNavigationStore]
 * knew for the paired installations (selected workspaces, Bots and active area)
 * without writing or deleting v1. The first [save] writes v3.
 */
class AidenAppNavigationV3Store(
    private val storageDir: File,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    private val legacyStore: AidenProductNavigationStore? = null
) {
    private val json = Json {
        ignoreUnknownKeys = true
        encodeDefaults = true
        prettyPrint = false
    }
    private val storeFile = File(storageDir, FILE_NAME)
    private val legacyFile = File(storageDir, LEGACY_FILE_NAME)
    private val mutex = Mutex()
    private var loaded = false

    private val _snapshot = MutableStateFlow(AidenAppNavigationV3Snapshot())
    val snapshot: StateFlow<AidenAppNavigationV3Snapshot> = _snapshot.asStateFlow()

    /**
     * Loads the saved v3 snapshot off the main thread. When no v3 file exists yet,
     * migrates the selected tab/paths of v1 [AidenProductNavigationStore] for
     * [installations], using [selectedInstanceId] when given. Supplies
     * [installations] so saved routes to machines that are no longer paired (or an
     * older pairing of one) are dropped.
     */
    suspend fun load(
        installations: List<AidenInstallation> = emptyList(),
        selectedInstanceId: String? = null
    ): AidenAppNavigationV3Snapshot = mutex.withLock {
        loadLocked(installations, selectedInstanceId)
    }

    /** Saves [snapshot] off the main thread; returns false when the bounded size cap refuses it. */
    suspend fun save(snapshot: AidenAppNavigationV3Snapshot): Boolean = mutex.withLock {
        withContext(ioDispatcher) {
            val next = snapshot.sanitized()
            val bytes = runCatching { json.encodeToString(next).toByteArray(Charsets.UTF_8) }
                .getOrNull() ?: return@withContext false
            if (bytes.size > MAX_SNAPSHOT_BYTES) return@withContext false
            val written = writeBytes(bytes)
            loaded = true
            _snapshot.value = next
            written
        }
    }

    /** Loads if needed, transforms the snapshot and persists it off the main thread. */
    suspend fun update(
        transform: (AidenAppNavigationV3Snapshot) -> AidenAppNavigationV3Snapshot
    ): AidenAppNavigationV3Snapshot = mutex.withLock {
        withContext(ioDispatcher) {
            val current = if (loaded) {
                _snapshot.value
            } else {
                readSnapshot(emptyList(), null).also { loaded = true }
            }
            val next = transform(current).sanitized()
            val bytes = runCatching { json.encodeToString(next).toByteArray(Charsets.UTF_8) }
                .getOrNull() ?: return@withContext current
            if (bytes.size > MAX_SNAPSHOT_BYTES) return@withContext current
            writeBytes(bytes)
            _snapshot.value = next
            next
        }
    }

    /** Removes every route and recent destination belonging to an unpaired machine. */
    suspend fun purge(instanceId: String): AidenAppNavigationV3Snapshot =
        update { it.removingInstance(instanceId) }

    /** Records [item] as the newest recent destination and persists it. */
    suspend fun recordRecentDestination(item: AidenDockRecentItem): AidenAppNavigationV3Snapshot =
        update { it.withRecentDestination(item) }

    private suspend fun loadLocked(
        installations: List<AidenInstallation>,
        selectedInstanceId: String?
    ): AidenAppNavigationV3Snapshot = withContext(ioDispatcher) {
        val next = readSnapshot(installations, selectedInstanceId)
        loaded = true
        _snapshot.value = next
        next
    }

    private fun readSnapshot(
        installations: List<AidenInstallation>,
        selectedInstanceId: String?
    ): AidenAppNavigationV3Snapshot {
        if (storeFile.exists()) {
            if (storeFile.length() <= 0L || storeFile.length() > MAX_SNAPSHOT_BYTES) {
                return AidenAppNavigationV3Snapshot()
            }
            val text = runCatching { storeFile.readText(Charsets.UTF_8) }.getOrNull()
                ?: return AidenAppNavigationV3Snapshot()
            val decoded = decodeSnapshot(text) ?: return AidenAppNavigationV3Snapshot()
            return if (installations.isEmpty()) decoded else decoded.droppingRoutes(outside = installations)
        }
        val legacy = legacyStore ?: if (legacyFile.exists()) {
            AidenProductNavigationStore(storageDir)
        } else {
            null
        } ?: return AidenAppNavigationV3Snapshot()
        return migrateFromLegacy(legacy, installations, selectedInstanceId)
    }

    private fun migrateFromLegacy(
        legacy: AidenProductNavigationStore,
        installations: List<AidenInstallation>,
        selectedInstanceId: String?
    ): AidenAppNavigationV3Snapshot {
        if (installations.isEmpty()) return AidenAppNavigationV3Snapshot()
        val selected = installations.firstOrNull { it.id == selectedInstanceId }
            ?: installations.firstOrNull()
        var migrated = AidenAppNavigationV3Snapshot()
        for (installation in installations) {
            val workspaceRoute = legacy.selectedWorkspaceId(installation.instanceId)
                ?.takeIf { AidenAppRouteV3.isSafeId(it) }
                ?.let {
                    AidenAppRouteV3.workspace(installation.instanceId, installation.deviceId, it)
                }
            val botRoute = legacy.selectedBotId(installation.instanceId)
                ?.takeIf { AidenAppRouteV3.isSafeId(it) }
                ?.let {
                    AidenAppRouteV3.bot(installation.instanceId, installation.deviceId, it)
                }
            if (installation.id == selected?.id) {
                if (workspaceRoute != null) {
                    migrated = migrated.copy(workspacesPath = listOf(workspaceRoute))
                }
                if (botRoute != null) {
                    migrated = migrated.copy(botsPath = listOf(botRoute))
                }
            } else {
                if (workspaceRoute != null) {
                    migrated = migrated.withSavedPath(
                        installation,
                        AidenAppTabV3.WORKSPACES,
                        listOf(workspaceRoute)
                    )
                }
                if (botRoute != null) {
                    migrated = migrated.withSavedPath(
                        installation,
                        AidenAppTabV3.BOTS,
                        listOf(botRoute)
                    )
                }
            }
        }
        val selectedArea = selected?.let { legacy.selectedArea(it.instanceId) }
        val tab = when {
            selectedArea == AidenProductArea.BOTS && migrated.botsPath.isNotEmpty() -> AidenAppTabV3.BOTS
            selectedArea == AidenProductArea.WORKSPACES && migrated.workspacesPath.isNotEmpty() ->
                AidenAppTabV3.WORKSPACES
            else -> AidenAppTabV3.CHATS
        }
        return migrated.copy(tab = tab).droppingRoutes(outside = installations)
    }

    /**
     * Reads the snapshot field by field, like iOS `AidenAppNavigationSnapshot`'s
     * decoder: an unknown or malformed tab reads as Chats (a v2 `search` tab
     * becomes Chats), and a route this build can't read costs only that route.
     */
    private fun decodeSnapshot(text: String): AidenAppNavigationV3Snapshot? {
        val root = runCatching { json.parseToJsonElement(text) }.getOrNull() as? JsonObject
            ?: return null
        val tab = (root["tab"] as? JsonPrimitive)
            ?.takeIf { it.isString }
            ?.content
            ?.let(AidenAppTabV3::fromWireValue)
            ?: AidenAppTabV3.CHATS
        fun decodeRoute(element: JsonElement): AidenAppRouteV3? =
            runCatching {
                json.decodeFromJsonElement(AidenAppRouteV3.serializer(), element)
            }.getOrNull()?.takeIf { it.isValid() }
        fun decodePath(key: String): List<AidenAppRouteV3> {
            val array = root[key] as? JsonArray ?: return emptyList()
            return array.mapNotNull(::decodeRoute)
        }
        val savedPaths = buildMap {
            val map = root["savedPaths"] as? JsonObject ?: return@buildMap
            for ((key, value) in map) {
                val array = value as? JsonArray ?: continue
                val path = array.mapNotNull(::decodeRoute)
                if (path.isNotEmpty()) put(key, path)
            }
        }
        val recentDestinations = (root["recentDestinations"] as? JsonArray)
            ?.mapNotNull { element ->
                runCatching {
                    json.decodeFromJsonElement(AidenDockRecentItem.serializer(), element)
                }.getOrNull()?.takeIf { it.isValid() }
            }
            ?: emptyList()
        return AidenAppNavigationV3Snapshot(
            tab = tab,
            chatsPath = decodePath("chatsPath"),
            inboxPath = decodePath("inboxPath"),
            botsPath = decodePath("botsPath"),
            workspacesPath = decodePath("workspacesPath"),
            savedPaths = savedPaths,
            recentDestinations = recentDestinations
        ).sanitized()
    }

    private fun writeBytes(bytes: ByteArray): Boolean {
        var temp: File? = null
        return try {
            storageDir.mkdirs()
            val candidate = File(storageDir, "$FILE_NAME.tmp")
            temp = candidate
            candidate.writeBytes(bytes)
            try {
                Files.move(
                    candidate.toPath(),
                    storeFile.toPath(),
                    StandardCopyOption.ATOMIC_MOVE,
                    StandardCopyOption.REPLACE_EXISTING
                )
            } catch (_: AtomicMoveNotSupportedException) {
                Files.move(
                    candidate.toPath(),
                    storeFile.toPath(),
                    StandardCopyOption.REPLACE_EXISTING
                )
            }
            true
        } catch (_: Exception) {
            false
        } finally {
            if (temp?.exists() == true) temp.delete()
        }
    }

    companion object {
        const val FILE_NAME = "aiden.product-navigation.v3.json"
        const val LEGACY_FILE_NAME = "product_navigation.json"
        const val MAX_SNAPSHOT_BYTES = 1_048_576
    }
}
