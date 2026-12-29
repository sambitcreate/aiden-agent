package sbtbiswas.AidenOnTheGo.features.demo

import android.content.Intent
import androidx.annotation.StringRes
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteProtocol
import java.util.Locale

/**
 * A deterministic, in-app demo world for screenshots, visual audits and UI tests.
 * It is only active when a launch explicitly names one of [AidenDemoScenario], through
 * `AidenDemoLaunch.EXTRA_SCENARIO`. Nothing here reads or writes the person's real
 * installations; [AidenDemoBootstrap] builds ephemeral installation records instead.
 */
data class AidenDemoMachineSpec(
    val instanceId: String,
    val displayName: String,
    val host: String
) {
    val endpoint: String get() = "https://$host${AidenRemoteProtocol.BASE_PATH}"
}

enum class AidenDemoScenario(
    val wireValue: String,
    @param:StringRes val titleRes: Int,
    @param:StringRes val summaryRes: Int
) {
    /** Zero paired machines; the calm first-run shell. */
    UNPAIRED(
        "unpaired",
        R.string.demo_scenario_unpaired_title,
        R.string.demo_scenario_unpaired_summary
    ),

    /** Studio Mac and MacBook Pro answering every screen. */
    FULL(
        "full",
        R.string.demo_scenario_full_title,
        R.string.demo_scenario_full_summary
    ),

    /** Inline approval and question cards waiting in the Inbox. */
    INBOX_PROMPTS(
        "inbox_prompts",
        R.string.demo_scenario_inbox_prompts_title,
        R.string.demo_scenario_inbox_prompts_summary
    ),

    /** A workspace chat with rich Markdown and a live interactive HTML visual. */
    LIVE_VISUAL(
        "live_visual",
        R.string.demo_scenario_live_visual_title,
        R.string.demo_scenario_live_visual_summary
    ),

    /** Revision 71: workspace HTML artifacts, Keep Awake, Usage and memory receipts. */
    REV71(
        "rev71",
        R.string.demo_scenario_rev71_title,
        R.string.demo_scenario_rev71_summary
    ),

    /** A chat driven through the Agent Slider model and thinking controls. */
    AGENT_SLIDER(
        "agent_slider",
        R.string.demo_scenario_agent_slider_title,
        R.string.demo_scenario_agent_slider_summary
    ),

    /** Home with the active Live Voice call overlay. */
    LIVE_VOICE(
        "live_voice",
        R.string.demo_scenario_live_voice_title,
        R.string.demo_scenario_live_voice_summary
    ),

    /** Bot chat, profile, Open Work, Watches, Peers and Plans with revision 61 cards. */
    BOT_UX(
        "bot_ux",
        R.string.demo_scenario_bot_ux_title,
        R.string.demo_scenario_bot_ux_summary
    );

    val machines: List<AidenDemoMachineSpec>
        get() = if (this == UNPAIRED) emptyList() else AidenDemoMachines.all

    val defaultMachineId: String?
        get() = machines.firstOrNull()?.instanceId

    val defaultRoute: AidenDemoRoute
        get() = when (this) {
            UNPAIRED -> AidenDemoRoute.Pairing
            FULL -> AidenDemoRoute.Home
            INBOX_PROMPTS -> AidenDemoRoute.Inbox
            LIVE_VISUAL -> AidenDemoRoute.Chat(AidenDemoIds.CHAT_STUDIO_1)
            REV71 -> AidenDemoRoute.Artifacts(AidenDemoIds.WORKSPACE_APP)
            AGENT_SLIDER -> AidenDemoRoute.Chat(AidenDemoIds.CHAT_STUDIO_1)
            LIVE_VOICE -> AidenDemoRoute.Home
            BOT_UX -> AidenDemoRoute.Bot(AidenDemoIds.BOT_SCOUT)
        }

    companion object {
        fun fromWire(raw: String): AidenDemoScenario? =
            entries.firstOrNull { it.wireValue == raw.trim().lowercase(Locale.US) }
    }
}

enum class AidenDemoTheme(
    val wireValue: String,
    @param:StringRes val labelRes: Int,
    val isDark: Boolean
) {
    LIGHT("light", R.string.demo_theme_light, false),
    DARK("dark", R.string.demo_theme_dark, true);

    companion object {
        fun fromWire(raw: String): AidenDemoTheme? =
            entries.firstOrNull { it.wireValue == raw.trim().lowercase(Locale.US) }
    }
}

sealed interface AidenDemoRoute {
    val wireValue: String

    data object Home : AidenDemoRoute {
        override val wireValue: String = "home"
    }

    data object Inbox : AidenDemoRoute {
        override val wireValue: String = "inbox"
    }

    data object Chats : AidenDemoRoute {
        override val wireValue: String = "chats"
    }

    data object Bots : AidenDemoRoute {
        override val wireValue: String = "bots"
    }

    data object Workspaces : AidenDemoRoute {
        override val wireValue: String = "workspaces"
    }

    data class Chat(val chatId: String) : AidenDemoRoute {
        override val wireValue: String get() = "chat:$chatId"
    }

    data class Bot(val botId: String) : AidenDemoRoute {
        override val wireValue: String get() = "bot:$botId"
    }

    data class Artifacts(val workspaceId: String) : AidenDemoRoute {
        override val wireValue: String get() = "artifacts:$workspaceId"
    }

    data object Usage : AidenDemoRoute {
        override val wireValue: String = "usage"
    }

    data object Scheduled : AidenDemoRoute {
        override val wireValue: String = "scheduled"
    }

    data object Settings : AidenDemoRoute {
        override val wireValue: String = "settings"
    }

    data object Appearance : AidenDemoRoute {
        override val wireValue: String = "appearance"
    }

    data object Pairing : AidenDemoRoute {
        override val wireValue: String = "pairing"
    }

    data object Search : AidenDemoRoute {
        override val wireValue: String = "search"
    }

    data object Machines : AidenDemoRoute {
        override val wireValue: String = "machines"
    }

    /** Home with the full-screen Live Voice overlay open. */
    data object LiveVoice : AidenDemoRoute {
        override val wireValue: String = "live_voice"
    }

    companion object {
        private val SAFE_IDENTIFIER = Regex("^[A-Za-z0-9._:-]{1,160}$")

        fun parse(raw: String): AidenDemoRoute? {
            val value = raw.trim()
            return when {
                value.isEmpty() -> null
                value == "home" -> Home
                value == "inbox" -> Inbox
                value == "chats" -> Chats
                value == "bots" -> Bots
                value == "workspaces" -> Workspaces
                value == "usage" -> Usage
                value == "scheduled" -> Scheduled
                value == "settings" -> Settings
                value == "appearance" -> Appearance
                value == "pairing" -> Pairing
                value == "search" -> Search
                value == "machines" -> Machines
                value == "live_voice" -> LiveVoice
                value.startsWith("chat:") -> value.removePrefix("chat:").takeIf(SAFE_IDENTIFIER::matches)?.let(::Chat)
                value.startsWith("bot:") -> value.removePrefix("bot:").takeIf(SAFE_IDENTIFIER::matches)?.let(::Bot)
                value.startsWith("artifacts:") ->
                    value.removePrefix("artifacts:").takeIf(SAFE_IDENTIFIER::matches)?.let(::Artifacts)
                else -> null
            }
        }
    }
}

/**
 * The launch configuration read from an explicit demo launch:
 * `aiden_demo_scenario` (required), optional `aiden_demo_theme` (`light` | `dark`),
 * `aiden_demo_route` (for example `chat:chat_studio_1`, `bot:bot_scout`,
 * `artifacts:workspace_app`) and `aiden_demo_machine` (a demo instance id).
 */
data class AidenDemoLaunch(
    val scenario: AidenDemoScenario,
    val theme: AidenDemoTheme? = null,
    val route: AidenDemoRoute = scenario.defaultRoute,
    val machineId: String? = scenario.defaultMachineId?.takeIf { it in scenario.machines.map { machine -> machine.instanceId } }
) {
    val machines: List<AidenDemoMachineSpec> get() = scenario.machines

    fun machine(instanceId: String? = machineId ?: scenario.defaultMachineId): AidenDemoMachineSpec? =
        scenario.machines.firstOrNull { it.instanceId == instanceId }

    companion object {
        const val EXTRA_SCENARIO = "aiden_demo_scenario"
        const val EXTRA_THEME = "aiden_demo_theme"
        const val EXTRA_ROUTE = "aiden_demo_route"
        const val EXTRA_MACHINE = "aiden_demo_machine"

        /** Null when the launch is an ordinary (non-demo) one. An unknown scenario fails loudly. */
        fun fromExtras(extras: Map<String, Any?>): AidenDemoLaunch? = parse { extras[it] }

        fun fromIntent(intent: Intent?): AidenDemoLaunch? = if (intent == null) {
            null
        } else {
            parse { key -> intent.getStringExtra(key) }
        }

        private fun parse(read: (String) -> Any?): AidenDemoLaunch? {
            val rawScenario = (read(EXTRA_SCENARIO) as? String)?.trim()?.takeIf { it.isNotEmpty() } ?: return null
            val scenario = AidenDemoScenario.fromWire(rawScenario)
                ?: throw IllegalArgumentException(
                    "$EXTRA_SCENARIO needs one of: ${AidenDemoScenario.entries.joinToString(", ") { it.wireValue }}"
                )
            val rawTheme = (read(EXTRA_THEME) as? String)?.trim()?.takeIf { it.isNotEmpty() }
            val theme = rawTheme?.let {
                AidenDemoTheme.fromWire(it)
                    ?: throw IllegalArgumentException(
                        "$EXTRA_THEME needs one of: ${AidenDemoTheme.entries.joinToString(", ") { entry -> entry.wireValue }}"
                    )
            }
            val rawRoute = (read(EXTRA_ROUTE) as? String)?.trim()?.takeIf { it.isNotEmpty() }
            val route = rawRoute?.let(AidenDemoRoute::parse) ?: scenario.defaultRoute
            val machineId = (read(EXTRA_MACHINE) as? String)?.trim()?.takeIf { id ->
                scenario.machines.any { it.instanceId == id }
            }
            return AidenDemoLaunch(scenario = scenario, theme = theme, route = route, machineId = machineId)
        }
    }
}

object AidenDemoMachines {
    val studio = AidenDemoMachineSpec(
        instanceId = AidenDemoIds.STUDIO,
        displayName = "Studio Mac",
        host = "demo-studio.aiden.local"
    )
    val laptop = AidenDemoMachineSpec(
        instanceId = AidenDemoIds.LAPTOP,
        displayName = "MacBook Pro",
        host = "demo-laptop.aiden.local"
    )
    val all: List<AidenDemoMachineSpec> = listOf(studio, laptop)
}

object AidenDemoIds {
    const val STUDIO = "studio"
    const val LAPTOP = "laptop"

    const val BOT_SCOUT = "bot_scout"
    const val BOT_RELAY = "bot_relay"
    const val BOT_COURIER = "bot_courier"

    const val WORKSPACE_APP = "workspace_app"
    const val WORKSPACE_NOTES = "workspace_notes"
    const val WORKSPACE_PROTOTYPE = "workspace_prototype"
    const val WORKSPACE_UPLOAD_RETRY = "workspace_upload_retry"
    const val WORKSPACE_NO_WORKSPACE = "default"

    const val CHAT_STUDIO_1 = "chat_studio_1"
    const val CHAT_STUDIO_2 = "chat_studio_2"
    const val CHAT_STUDIO_3 = "chat_studio_3"
    const val CHAT_STUDIO_4 = "chat_studio_4"
    const val CHAT_STUDIO_5 = "chat_studio_5"
    const val CHAT_STUDIO_6 = "chat_studio_6"
    const val CHAT_STUDIO_7 = "chat_studio_7"
    const val CHAT_DEMO_NEW = "chat_demo_new"

    const val VISUAL_WEEKLY = "visual_demo_weekly"

    const val ARTIFACT_RELEASE_CHECKLIST = "artifact_release_checklist"
    const val ARTIFACT_WEEKLY_METRICS = "artifact_weekly_metrics"
    const val ARTIFACT_CRASH_TRIAGE = "artifact_crash_triage"
    const val ARTIFACT_READING_LIST = "artifact_reading_list"

    const val ROUTINE_SCOUT_MORNING_BRIEF = "routine_morning_brief"
    const val ROUTINE_SCOUT_WEEKLY_REVIEW = "routine_weekly_review"
    const val ROUTINE_RELAY_RELEASE_CHECK = "routine_relay_daily"
    const val ROUTINE_COURIER_INBOX_SWEEP = "routine_courier_daily"

    const val INBOX_APPROVAL_RUN = "run_inbox_chat_studio_1"
    const val INBOX_APPROVAL_ID = "approval_inbox_chat_studio_1"
    const val INBOX_QUESTION_RUN = "run_inbox_chat_studio_3"
    const val INBOX_QUESTION_PROMPT_ID = "prompt_inbox_chat_studio_3"

    const val BOT_APPROVAL_WAIT_ID = "8d1e2f3a-4b5c-4d6e-9f70-a1b2c3d4e5f7"
    const val BOT_HANDOFF_WAIT_ID = "9e2f3a4b-5c6d-4e7f-8a9b-b2c3d4e5f6a7"
    const val ROUTINE_PROPOSAL_ID = "4f6c2a1e-8b3d-4c5f-9a7e-0b1c2d3e4f5a"

    const val LIVE_VOICE_SESSION_ID = "live_demo_session_00000001"
}
