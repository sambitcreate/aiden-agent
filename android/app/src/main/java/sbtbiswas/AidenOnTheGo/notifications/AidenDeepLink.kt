package sbtbiswas.AidenOnTheGo.notifications

import java.net.URI
import java.net.URLDecoder

/**
 * Destinations reachable from external links, launcher shortcuts, widgets, and notifications.
 *
 * Kept as an open hierarchy so the app can add destinations without breaking dispatchers that
 * have not learned them yet; dispatchers fail closed on anything they do not recognize.
 */
abstract class AidenNavigationDestination {
    object NewChat : AidenNavigationDestination()
    data class Chat(val chatId: String) : AidenNavigationDestination()
    /** A Bot's conversation, addressed by the Bot's stable ID; the app resolves its chat. */
    data class BotChat(val botId: String) : AidenNavigationDestination()
    data object Inbox : AidenNavigationDestination()
    data object Bots : AidenNavigationDestination()
    data object Workspaces : AidenNavigationDestination()
    data object CatchUp : AidenNavigationDestination()
    /** A Live Voice call, optionally attached to an existing chat or Bot. */
    data class LiveVoice(val chatId: String? = null, val botId: String? = null) : AidenNavigationDestination()
    data object ScheduledTasks : AidenNavigationDestination()
    data object Search : AidenNavigationDestination()
    data object Machines : AidenNavigationDestination()
}

data class AidenNavigationRequest(
    val destination: AidenNavigationDestination,
    val instanceId: String? = null,
    val workspaceId: String? = null,
    val startsVoice: Boolean = false
)

object AidenDeepLink {
    const val SCHEME = "aiden-otg"

    fun newChatUrl(instanceId: String? = null, workspaceId: String? = null, startsVoice: Boolean = false): String {
        val host = if (startsVoice) "new-chat-voice" else "new-chat"
        val params = mutableListOf<String>()
        instanceId?.let { params.add("instance=$it") }
        workspaceId?.let { params.add("workspace=$it") }
        return if (params.isEmpty()) {
            "$SCHEME://$host"
        } else {
            "$SCHEME://$host?${params.joinToString("&")}"
        }
    }

    fun chatUrl(instanceId: String, chatId: String): String {
        return "$SCHEME://chat?instance=$instanceId&chat=$chatId"
    }

    /** `aiden-otg://bot/{botId}/chat[?instance=…]`, matching the iOS link shape. */
    fun botChatUrl(botId: String, instanceId: String? = null): String? {
        if (!isSafeId(botId) || (instanceId != null && !isSafeId(instanceId))) return null
        val base = "$SCHEME://bot/$botId/chat"
        return if (instanceId == null) base else "$base?instance=$instanceId"
    }

    fun inboxUrl(): String = "$SCHEME://inbox"

    fun botsUrl(): String = "$SCHEME://bots"

    fun workspacesUrl(): String = "$SCHEME://workspaces"

    fun catchUpUrl(): String = "$SCHEME://catch-up"

    fun searchUrl(): String = "$SCHEME://search"

    fun machinesUrl(): String = "$SCHEME://machines"

    /** `aiden-otg://live-voice[?instance=…&chat=…&bot=…]`; null when any supplied ID is unsafe. */
    fun liveVoiceUrl(
        instanceId: String? = null,
        chatId: String? = null,
        botId: String? = null
    ): String? {
        if (listOfNotNull(instanceId, chatId, botId).any { !isSafeId(it) }) return null
        val params = buildList {
            instanceId?.let { add("instance=$it") }
            chatId?.let { add("chat=$it") }
            botId?.let { add("bot=$it") }
        }
        return if (params.isEmpty()) "$SCHEME://live-voice" else "$SCHEME://live-voice?${params.joinToString("&")}"
    }

    /** `aiden-otg://scheduled-tasks[?instance=…]`; null when the instance ID is unsafe. */
    fun scheduledTasksUrl(instanceId: String? = null): String? {
        if (instanceId != null && !isSafeId(instanceId)) return null
        return if (instanceId == null) "$SCHEME://scheduled-tasks" else "$SCHEME://scheduled-tasks?instance=$instanceId"
    }

    fun parse(uriString: String): AidenNavigationRequest? {
        return try {
            val uri = URI(uriString)
            if (uri.scheme?.lowercase() != SCHEME) return null
            val host = uri.host?.lowercase() ?: return null
            if (host == "bot") return parseBotChat(uri)

            if (uri.rawUserInfo != null || uri.port != -1 || uri.rawFragment != null) return null
            // Widgets and shortcuts use `aiden-otg://chat/{chatId}?instance=…`; links built by the
            // app and iOS use `aiden-otg://chat?instance=…&chat=…`. Both open the same chat.
            if (host == "chat" && !uri.rawPath.isNullOrEmpty()) return parsePathChat(uri)
            if (!uri.rawPath.isNullOrEmpty()) return null
            when (host) {
                // Legacy voice links still open the new-chat confirmation, without recording authority.
                "new-chat", "new-chat-voice" -> {
                    val query = parseQuery(uri, NEW_CHAT_KEYS) ?: return null
                    if (query["chat"] != null) return null
                    AidenNavigationRequest(
                        destination = AidenNavigationDestination.NewChat,
                        instanceId = query["instance"],
                        workspaceId = query["workspace"],
                        startsVoice = false
                    )
                }
                "chat" -> {
                    val query = parseQuery(uri, CHAT_KEYS) ?: return null
                    val instanceId = query["instance"] ?: return null
                    val chatId = query["chat"] ?: return null
                    if (query["workspace"] != null) return null
                    AidenNavigationRequest(AidenNavigationDestination.Chat(chatId), instanceId, null, false)
                }
                "inbox" -> simpleRequest(uri, AidenNavigationDestination.Inbox)
                "bots" -> simpleRequest(uri, AidenNavigationDestination.Bots)
                "workspaces" -> simpleRequest(uri, AidenNavigationDestination.Workspaces)
                "catch-up" -> simpleRequest(uri, AidenNavigationDestination.CatchUp)
                "search" -> simpleRequest(uri, AidenNavigationDestination.Search)
                "machines" -> simpleRequest(uri, AidenNavigationDestination.Machines)
                "live-voice" -> {
                    val query = parseQuery(uri, LIVE_VOICE_KEYS) ?: return null
                    AidenNavigationRequest(
                        destination = AidenNavigationDestination.LiveVoice(
                            chatId = query["chat"],
                            botId = query["bot"]
                        ),
                        instanceId = query["instance"],
                        workspaceId = null,
                        startsVoice = false
                    )
                }
                "scheduled-tasks" -> {
                    val query = parseQuery(uri, SCHEDULED_TASKS_KEYS) ?: return null
                    AidenNavigationRequest(
                        destination = AidenNavigationDestination.ScheduledTasks,
                        instanceId = query["instance"],
                        workspaceId = null,
                        startsVoice = false
                    )
                }
                else -> null
            }
        } catch (_: Exception) {
            null
        }
    }

    private fun parsePathChat(uri: URI): AidenNavigationRequest? {
        val segments = (uri.rawPath ?: return null).split("/")
        if (segments.size != 2 || segments[0].isNotEmpty() || !isSafeId(segments[1])) return null
        val query = parseQuery(uri, PATH_CHAT_KEYS) ?: return null
        val instanceId = query["instance"] ?: return null
        return AidenNavigationRequest(AidenNavigationDestination.Chat(segments[1]), instanceId, null, false)
    }

    private fun simpleRequest(uri: URI, destination: AidenNavigationDestination): AidenNavigationRequest? {
        val query = parseQuery(uri, SIMPLE_KEYS) ?: return null
        if (query.isNotEmpty()) return null
        return AidenNavigationRequest(destination, null, null, false)
    }

    private fun parseQuery(uri: URI, allowedKeys: Set<String>): Map<String, String>? {
        val items = uri.rawQuery?.takeIf { it.isNotEmpty() }?.split("&") ?: return emptyMap()
        val queryMap = mutableMapOf<String, String>()
        for (item in items) {
            val parts = item.split("=", limit = 2)
            if (parts.size != 2) return null
            val name = URLDecoder.decode(parts[0], "UTF-8")
            val value = URLDecoder.decode(parts[1], "UTF-8")
            if (name !in allowedKeys || !isSafeId(value) || queryMap.put(name, value) != null) return null
        }
        return queryMap
    }

    private fun parseBotChat(uri: URI): AidenNavigationRequest? {
        if (uri.rawUserInfo != null || uri.port != -1 || uri.rawFragment != null) return null
        // Use the raw path so a percent-encoded separator can never decode into a different Bot ID;
        // allow only `%3A`/`%3a` for colons in Bot IDs.
        val segments = (uri.rawPath ?: return null).split("/")
        if (segments.size != 3 || segments[0].isNotEmpty() || segments[2] != "chat") return null
        val botId = segments[1].replace("%3A", ":").replace("%3a", ":")
        if (!isSafeId(botId)) return null
        val rawQuery = uri.rawQuery
        val instanceId = if (rawQuery.isNullOrEmpty()) {
            null
        } else {
            val parts = rawQuery.split("=", limit = 2)
            if (rawQuery.contains("&") || parts.size != 2 || parts[0] != "instance") return null
            val decodedInstance = parts[1].replace("%3A", ":").replace("%3a", ":")
            decodedInstance.takeIf { isSafeId(it) } ?: return null
        }
        return AidenNavigationRequest(AidenNavigationDestination.BotChat(botId), instanceId, null, false)
    }

    private val safeIdPattern = Regex("^[A-Za-z0-9._:-]{1,160}$")

    internal fun isSafeId(value: String): Boolean = safeIdPattern.matches(value)

    private val NEW_CHAT_KEYS = setOf("instance", "workspace", "chat")
    private val CHAT_KEYS = setOf("instance", "workspace", "chat")
    private val PATH_CHAT_KEYS = setOf("instance")
    private val LIVE_VOICE_KEYS = setOf("instance", "chat", "bot")
    private val SCHEDULED_TASKS_KEYS = setOf("instance")
    private val SIMPLE_KEYS = emptySet<String>()
}
