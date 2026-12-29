package sbtbiswas.AidenOnTheGo.features.demo

import android.content.Intent
import okhttp3.OkHttpClient
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceAudioIO
import sbtbiswas.AidenOnTheGo.networking.AidenLiveVoiceTransport
import sbtbiswas.AidenOnTheGo.persistence.AidenInstallationStore
import java.io.File

/**
 * Release-build stub for the explicit demo harness. The real demo world, fixtures
 * and strings live only in the debug source set; release builds never accept a
 * demo launch and always take the ordinary production path.
 */
class AidenDemoLaunch

enum class AidenDemoScenario(val wireValue: String) {
    UNPAIRED("unpaired")
}

enum class AidenDemoTheme(val isDark: Boolean) {
    LIGHT(false),
    DARK(true)
}

sealed interface AidenDemoRoute {
    data object Home : AidenDemoRoute
    data object Inbox : AidenDemoRoute
    data object Chats : AidenDemoRoute
    data object Bots : AidenDemoRoute
    data object Workspaces : AidenDemoRoute
    data class Chat(val chatId: String) : AidenDemoRoute
    data class Bot(val botId: String) : AidenDemoRoute
    data class Artifacts(val workspaceId: String) : AidenDemoRoute
    data object Usage : AidenDemoRoute
    data object Scheduled : AidenDemoRoute
    data object Settings : AidenDemoRoute
    data object Appearance : AidenDemoRoute
    data object Pairing : AidenDemoRoute
    data object Search : AidenDemoRoute
    data object Machines : AidenDemoRoute
    data object LiveVoice : AidenDemoRoute
}

class AidenDemoSession(
    val launch: AidenDemoLaunch,
    val scenario: AidenDemoScenario,
    val theme: AidenDemoTheme?,
    val route: AidenDemoRoute,
    val httpClient: OkHttpClient
) {
    fun ephemeralInstallationStore(parentDir: File): AidenInstallationStore? = null

    /** Release builds contain no demo Live Voice implementation. */
    fun createLiveVoicePair(): Pair<AidenLiveVoiceTransport, AidenLiveVoiceAudioIO>? = null
}

object AidenDemoBootstrap {
    fun fromIntent(intent: Intent?): AidenDemoLaunch? = null

    fun fromIntent(intent: Intent?, isDebuggable: Boolean): AidenDemoLaunch? = null

    fun start(launch: AidenDemoLaunch): AidenDemoSession? = null
}
