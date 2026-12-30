package sbtbiswas.AidenOnTheGo.navigation

import androidx.compose.runtime.Immutable
import androidx.compose.runtime.saveable.Saver

/** Pages inside Settings. [token] is the saved-state spelling and must stay stable. */
enum class AidenSettingsPage(val token: String) {
    ROOT("root"),
    APPEARANCE("appearance"),
    VOICE("voice"),
    PROVIDERS("providers"),
    ADD_PROVIDER("add-provider"),
    ABOUT("about"),
    APPROVALS("approvals"),
    APPROVAL_RULES("approval-rules"),
    AGENT_SLIDER("agent-slider"),
    NOTIFICATIONS("notifications"),
    MAC_TRANSCRIPTION("mac-transcription"),
    MEMORY("memory");

    companion object {
        fun fromToken(token: String): AidenSettingsPage? = entries.firstOrNull { it.token == token }
    }
}

@Immutable
sealed class AidenScreen {
    data object ProductShell : AidenScreen()
    data class ChatDetail(val chatId: String, val startsVoice: Boolean = false) : AidenScreen()
    data class BotProfile(val botId: String) : AidenScreen()
    /** A Bot's one chat, addressed by Bot id (revision 25); older Macs resolve a chat id. */
    data class BotChat(val botId: String) : AidenScreen()
    data class BotEditor(val botId: String?) : AidenScreen()
    /** Profile → Memory (revision 27, `bot-memory-v1`). */
    data class BotAllowed(val botId: String) : AidenScreen()
    data class BotMemory(val botId: String) : AidenScreen()
    data class BotWatches(val botId: String) : AidenScreen()
    data class BotPeers(val botId:String,val exchangeId:String?=null) : AidenScreen()
    data class BotRoutineModels(val botId: String) : AidenScreen()
    data class BotOpenWork(val botId: String) : AidenScreen()
    data class WorkspaceDetail(val workspaceId: String) : AidenScreen()
    data class WorkspaceFiles(val workspaceId: String) : AidenScreen()
    data class WorkspaceArtifacts(val workspaceId: String) : AidenScreen()
    /**
     * [opensCommit] comes from a run's changes card: the commit sheet opens once the
     * review is fresh. It is not saved, so a restored stack shows the review alone.
     */
    data class WorkspaceGit(val workspaceId: String, val opensCommit: Boolean = false) : AidenScreen()
    data object Usage : AidenScreen()
    data class Settings(val page: AidenSettingsPage = AidenSettingsPage.ROOT) : AidenScreen()
    data object Installations : AidenScreen()
    data object PairDesktop : AidenScreen()
    data object Search : AidenScreen()
    /**
     * Revision 72 (`live:voice`): a full-screen Live call, optionally scoped to a host, chat, or Bot.
     * [autoStart] is a one-shot launch request: only an explicit in-app tap or Demo opens the
     * microphone immediately. It is never saved, so restoration always waits for the Start CTA.
     */
    data class LiveVoice(
        val instanceId: String? = null,
        val chatId: String? = null,
        val botId: String? = null,
        val autoStart: Boolean = false
    ) : AidenScreen()
    data object Machines : AidenScreen()
    data class MachineDetail(val instanceId: String) : AidenScreen()
    data object ScheduledTasks : AidenScreen()
    data object CatchUpFinished : AidenScreen()

    /**
     * Stable identity for saved per-entry UI state. Voice start is a one-shot
     * launch request, not part of the destination, so it is excluded.
     */
    val stateKey: String get() = encode(this)

    internal companion object {
        private const val SEPARATOR = '|'
        private const val LIVE_VOICE_KIND = "live-voice"
        private const val LIVE_VOICE_MAX_TOKEN_LENGTH = 512
        private val SAFE_ID = Regex("^[A-Za-z0-9._:-]{1,160}$")

        private fun isSafeId(value: String): Boolean =
            value.length in 1..160 && SAFE_ID.matches(value) && value.none { it.isISOControl() }

        fun encode(screen: AidenScreen): String = when (screen) {
            ProductShell -> "shell"
            is ChatDetail -> "chat$SEPARATOR${screen.chatId}"
            is BotProfile -> "bot$SEPARATOR${screen.botId}"
            is BotChat -> "bot-chat$SEPARATOR${screen.botId}"
            is BotEditor -> screen.botId?.let { "bot-edit$SEPARATOR$it" } ?: "bot-new"
            is BotAllowed -> "bot-allowed$SEPARATOR${screen.botId}"
            is BotMemory -> "bot-memory$SEPARATOR${screen.botId}"
            is BotWatches -> "bot-watches$SEPARATOR${screen.botId}"
            is BotPeers -> "bot-peers$SEPARATOR${screen.botId}"+(screen.exchangeId?.let{"$SEPARATOR$it"} ?: "")
            is BotRoutineModels -> "bot-routine-models$SEPARATOR${screen.botId}"
            is BotOpenWork -> "bot-open-work$SEPARATOR${screen.botId}"
            is WorkspaceDetail -> "workspace$SEPARATOR${screen.workspaceId}"
            is WorkspaceFiles -> "files$SEPARATOR${screen.workspaceId}"
            is WorkspaceArtifacts -> "artifacts$SEPARATOR${screen.workspaceId}"
            is WorkspaceGit -> "git$SEPARATOR${screen.workspaceId}"
            Usage -> "usage"
            is Settings -> if (screen.page == AidenSettingsPage.ROOT) "settings" else "settings$SEPARATOR${screen.page.token}"
            Installations -> "installations"
            PairDesktop -> "pair"
            Search -> "search"
            is LiveVoice -> encodeLiveVoice(screen)
            Machines -> "machines"
            is MachineDetail -> "machine$SEPARATOR${screen.instanceId}"
            ScheduledTasks -> "scheduled"
            CatchUpFinished -> "catch-up-finished"
        }

        fun decode(token: String): AidenScreen? {
            val kind = token.substringBefore(SEPARATOR)
            val id = token.substringAfter(SEPARATOR, missingDelimiterValue = "")
            if (kind == LIVE_VOICE_KIND) return decodeLiveVoice(token)
            return when {
                kind == "shell" -> ProductShell
                kind == "bot-new" -> BotEditor(null)
                kind == "usage" && id.isEmpty() -> Usage
                kind == "settings" && id.isEmpty() -> Settings()
                kind == "installations" && id.isEmpty() -> Installations
                kind == "pair" && id.isEmpty() -> PairDesktop
                kind == "search" && id.isEmpty() -> Search
                kind == "machines" && id.isEmpty() -> Machines
                kind == "scheduled" && id.isEmpty() -> ScheduledTasks
                kind == "catch-up-finished" && id.isEmpty() -> CatchUpFinished
                id.isEmpty() -> null
                kind == "chat" -> ChatDetail(id)
                kind == "bot" -> BotProfile(id)
                kind == "bot-chat" -> BotChat(id)
                kind == "bot-edit" -> BotEditor(id)
                kind == "bot-allowed" -> BotAllowed(id)
                kind == "bot-memory" -> BotMemory(id)
                kind == "bot-watches" -> BotWatches(id)
                kind == "bot-peers" -> id.split(SEPARATOR).takeIf{it.size in 1..2 && it.all{part->SAFE_ID.matches(part)}}?.let{BotPeers(it[0],it.getOrNull(1))}
                kind == "bot-routine-models" -> BotRoutineModels(id)
                kind == "bot-open-work" -> BotOpenWork(id)
                kind == "workspace" -> id.takeIf { isSafeId(it) }?.let(::WorkspaceDetail)
                kind == "files" -> WorkspaceFiles(id)
                kind == "artifacts" -> WorkspaceArtifacts(id)
                kind == "git" -> WorkspaceGit(id)
                kind == "machine" -> id.takeIf { SAFE_ID.matches(it) }?.let(::MachineDetail)
                kind == "settings" -> AidenSettingsPage.fromToken(id)?.let(::Settings)
                else -> null
            }
        }

        private fun encodeLiveVoice(screen: LiveVoice): String {
            val parts = mutableListOf(LIVE_VOICE_KIND)
            screen.instanceId?.let { value ->
                require(isSafeId(value)) { "Live Voice instanceId is unsafe." }
                parts += "i=$value"
            }
            screen.chatId?.let { value ->
                require(isSafeId(value)) { "Live Voice chatId is unsafe." }
                parts += "c=$value"
            }
            screen.botId?.let { value ->
                require(isSafeId(value)) { "Live Voice botId is unsafe." }
                parts += "b=$value"
            }
            return parts.joinToString(SEPARATOR.toString())
        }

        private fun decodeLiveVoice(token: String): LiveVoice? {
            if (token.length > LIVE_VOICE_MAX_TOKEN_LENGTH) return null
            if (token == LIVE_VOICE_KIND) return LiveVoice()
            val parts = token.split(SEPARATOR)
            if (parts.firstOrNull() != LIVE_VOICE_KIND || parts.size !in 2..4) return null
            var instanceId: String? = null
            var chatId: String? = null
            var botId: String? = null
            var previousOrder = 0
            for (part in parts.drop(1)) {
                val divider = part.indexOf('=')
                if (divider <= 0) return null
                val key = part.substring(0, divider)
                val value = part.substring(divider + 1)
                if (!isSafeId(value)) return null
                when (key) {
                    "i" -> {
                        if (previousOrder >= 1) return null
                        previousOrder = 1
                        instanceId = value
                    }
                    "c" -> {
                        if (previousOrder >= 2) return null
                        previousOrder = 2
                        chatId = value
                    }
                    "b" -> {
                        if (previousOrder >= 3) return null
                        previousOrder = 3
                        botId = value
                    }
                    else -> return null
                }
            }
            return LiveVoice(instanceId, chatId, botId)
        }
    }
}

/**
 * The Activity's back stack. The product shell is always the root, so system
 * back at the root leaves the app while every pushed screen pops to the screen
 * that opened it instead of jumping straight to the shell.
 */
@Immutable
class AidenNavigationStack private constructor(val entries: List<AidenScreen>) {
    val current: AidenScreen get() = entries.last()
    val canPop: Boolean get() = entries.size > 1
    val depth: Int get() = entries.size

    fun push(screen: AidenScreen): AidenNavigationStack {
        if (screen == AidenScreen.ProductShell) return Root
        if (screen == current) return this
        // Voice start is a one-shot launch request: returning to a chat or Live
        // Voice later must not start the microphone again.
        val next = entries.map {
            when {
                it is AidenScreen.ChatDetail && it.startsVoice -> it.copy(startsVoice = false)
                it is AidenScreen.LiveVoice && it.autoStart -> it.copy(autoStart = false)
                else -> it
            }
        } + screen
        // Cap depth so a long chat-to-bot-to-chat chain cannot grow the saved
        // state without bound. The root is always kept.
        return AidenNavigationStack(
            if (next.size <= MAX_DEPTH) next else listOf(AidenScreen.ProductShell) + next.takeLast(MAX_DEPTH - 1)
        )
    }

    /** The stack below the current screen, or null at the root. */
    fun pop(): AidenNavigationStack? = if (canPop) AidenNavigationStack(entries.dropLast(1)) else null

    /** Deep links replace whatever was open with a fresh path from the shell. */
    fun resetTo(screen: AidenScreen): AidenNavigationStack = Root.push(screen)

    /**
     * A saved Bot editor hands off to that Bot's profile. When the editor was
     * opened from the same profile, return to it rather than stacking a copy.
     */
    fun completeBotEdit(botId: String): AidenNavigationStack {
        val profile = AidenScreen.BotProfile(botId)
        if (current !is AidenScreen.BotEditor) return push(profile)
        val below = pop() ?: Root
        return if (below.current == profile) below else below.push(profile)
    }

    /** Creating a Bot opens its chat in place of the create flow. */
    fun completeBotCreate(botId: String): AidenNavigationStack {
        val chat = AidenScreen.BotChat(botId)
        if (current !is AidenScreen.BotEditor) return push(chat)
        return (pop() ?: Root).push(chat)
    }

    /** True when this stack is [previous] with screens popped off its top. */
    fun isBackFrom(previous: AidenNavigationStack): Boolean =
        depth < previous.depth && previous.entries.take(depth).map { it.stateKey } == entries.map { it.stateKey }

    /** Screens of [previous] that no longer appear here, whose saved UI state can be dropped. */
    fun discardedFrom(previous: AidenNavigationStack): List<AidenScreen> {
        val kept = entries.mapTo(HashSet()) { it.stateKey }
        return previous.entries.filter { it.stateKey !in kept }
    }

    /** Saved-state form. Voice launch requests are dropped so recreation never restarts dictation. */
    fun encode(): List<String> = entries.map { AidenScreen.encode(it) }

    override fun equals(other: Any?): Boolean = other is AidenNavigationStack && other.entries == entries
    override fun hashCode(): Int = entries.hashCode()
    override fun toString(): String = "AidenNavigationStack($entries)"

    companion object {
        const val MAX_DEPTH = 16
        val Root = AidenNavigationStack(listOf(AidenScreen.ProductShell))

        fun decode(tokens: List<String>): AidenNavigationStack {
            val screens = tokens.mapNotNull { AidenScreen.decode(it) }.filter { it != AidenScreen.ProductShell }
            return screens.fold(Root) { stack, screen -> stack.push(screen) }
        }

        val Saver: Saver<AidenNavigationStack, ArrayList<String>> = Saver(
            save = { ArrayList(it.encode()) },
            restore = { decode(it) }
        )
    }
}
