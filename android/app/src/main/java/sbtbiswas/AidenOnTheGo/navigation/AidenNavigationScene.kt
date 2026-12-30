package sbtbiswas.AidenOnTheGo.navigation

import androidx.compose.runtime.Immutable
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAdaptiveLayout
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAdaptiveLayoutClass
import sbtbiswas.AidenOnTheGo.ui.theme.AidenWindowWidthClass
import sbtbiswas.AidenOnTheGo.ui.theme.toAdaptiveLayoutClass

/**
 * How the back stack is laid out in the window. Each scene is one slot of the host's
 * screen transition, identified by [key]; changes within a scene (a different detail in
 * the detail pane) animate inside it instead of replacing it.
 */
@Immutable
sealed interface AidenNavigationScene {
    val key: String

    /** Saved-state keys of the screens this scene composes. */
    val screenKeys: Set<String>

    /** One screen fills the window. */
    data class Single(val screen: AidenScreen) : AidenNavigationScene {
        override val key: String get() = screen.stateKey
        override val screenKeys: Set<String> get() = setOf(screen.stateKey)
    }

    /**
     * The product shell as a list pane beside a detail pane holding [detail], or a
     * placeholder while no destination is open. The detail cannot be the shell itself.
     */
    data class ListDetail(val detail: AidenScreen?) : AidenNavigationScene {
        override val key: String get() = KEY
        override val screenKeys: Set<String>
            get() = setOfNotNull(AidenScreen.ProductShell.stateKey, detail?.stateKey)

        /** The open chat in the detail pane, when the detail is a chat. */
        val chatId: String? get() = (detail as? AidenScreen.ChatDetail)?.chatId

        companion object {
            const val KEY = "list-detail"
        }
    }
}

/** The chat id of a destination when it is a chat, null otherwise. */
val AidenScreen.chatId: String?
    get() = (this as? AidenScreen.ChatDetail)?.chatId

/**
 * Whether [screen] can sit in the detail pane beside the shell on an expanded window or
 * an unfolded foldable. Only full-window flows (Bot edit, pairing, Search, and Live Voice)
 * stay single-pane; every content destination, including Settings pages, gets the
 * list-detail layout.
 */
fun AidenScreen.supportsSplitView(): Boolean = when (this) {
    AidenScreen.ProductShell,
    is AidenScreen.BotEditor,
    AidenScreen.PairDesktop,
    AidenScreen.Search,
    is AidenScreen.LiveVoice -> false
    is AidenScreen.ChatDetail,
    is AidenScreen.BotChat,
    is AidenScreen.BotProfile,
    is AidenScreen.BotAllowed,
    is AidenScreen.BotMemory,
    is AidenScreen.BotWatches,
    is AidenScreen.BotPeers,
    is AidenScreen.BotRoutineModels,
    is AidenScreen.BotOpenWork,
    is AidenScreen.WorkspaceDetail,
    is AidenScreen.WorkspaceFiles,
    is AidenScreen.WorkspaceArtifacts,
    is AidenScreen.WorkspaceGit,
    is AidenScreen.Settings,
    AidenScreen.Installations,
    AidenScreen.Machines,
    is AidenScreen.MachineDetail,
    AidenScreen.ScheduledTasks,
    AidenScreen.CatchUpFinished,
    AidenScreen.Usage -> true
}

/**
 * Picks the layout for [stack] in a window of [widthClass] and foldable posture.
 *
 * Expanded windows (`>= 840dp`) and any window with a vertical separating hinge show
 * the shell beside the destination it opened. A chain of detail destinations keeps its
 * top screen in the detail pane so back walks through them there. Any stack whose top
 * is a full-window screen (Bot editor or pairing), and every stack on compact and medium
 * windows without a vertical hinge, shows its top screen alone.
 */
fun aidenNavigationScene(
    stack: AidenNavigationStack,
    widthClass: AidenWindowWidthClass,
    hasVerticalHinge: Boolean = false
): AidenNavigationScene = aidenNavigationScene(
    stack = stack,
    layoutClass = widthClass.toAdaptiveLayoutClass(),
    hasVerticalHinge = hasVerticalHinge
)

/** [AidenAdaptiveLayoutClass] overload for adaptive shell call sites and tests. */
fun aidenNavigationScene(
    stack: AidenNavigationStack,
    layoutClass: AidenAdaptiveLayoutClass,
    hasVerticalHinge: Boolean = false
): AidenNavigationScene {
    val splits = layoutClass == AidenAdaptiveLayoutClass.EXPANDED || hasVerticalHinge
    if (!splits) return AidenNavigationScene.Single(stack.current)
    val above = stack.entries.drop(1)
    if (above.isEmpty()) return AidenNavigationScene.ListDetail(null)
    if (above.all { it.supportsSplitView() }) {
        return AidenNavigationScene.ListDetail(above.last())
    }
    return AidenNavigationScene.Single(stack.current)
}

/** Resolves the layout directly from a window's full adaptive layout (width class + posture). */
fun aidenNavigationScene(
    stack: AidenNavigationStack,
    adaptiveLayout: AidenAdaptiveLayout
): AidenNavigationScene = aidenNavigationScene(
    stack = stack,
    layoutClass = adaptiveLayout.layoutClass,
    hasVerticalHinge = adaptiveLayout.hasVerticalHinge
)

/** Whether [screen] sits directly on the shell, so a list pane beside it already leads back. */
fun AidenNavigationStack.opensFromShell(screen: AidenScreen): Boolean =
    entries.getOrNull(1)?.stateKey == screen.stateKey

/**
 * How a screen enters and exits the window when pushed onto or popped off the stack.
 *
 * Mirrors iOS presentation semantics:
 * - [PUSH]: Full-width layered horizontal slide with subtle parallax underneath (like `NavigationStack`).
 * - [MODAL_COVER]: Rises full-screen from the bottom over the previous screen (like `.sheet` / `.fullScreenCover`).
 * - [SEARCH_OVERLAY]: Slides in from the trailing edge combined with opacity (like iOS `AidenSearchPage`).
 */
enum class AidenScreenTransitionStyle {
    PUSH,
    MODAL_COVER,
    SEARCH_OVERLAY
}

/** Resolves the presentation transition style for [screen], matching iOS navigation semantics. */
fun aidenScreenTransitionStyle(screen: AidenScreen): AidenScreenTransitionStyle = when (screen) {
    AidenScreen.PairDesktop,
    is AidenScreen.BotEditor,
    is AidenScreen.LiveVoice -> AidenScreenTransitionStyle.MODAL_COVER
    AidenScreen.Search -> AidenScreenTransitionStyle.SEARCH_OVERLAY
    AidenScreen.ProductShell,
    is AidenScreen.ChatDetail,
    is AidenScreen.BotChat,
    is AidenScreen.BotProfile,
    is AidenScreen.BotAllowed,
    is AidenScreen.BotMemory,
    is AidenScreen.BotWatches,
    is AidenScreen.BotPeers,
    is AidenScreen.BotRoutineModels,
    is AidenScreen.BotOpenWork,
    is AidenScreen.WorkspaceDetail,
    is AidenScreen.WorkspaceFiles,
    is AidenScreen.WorkspaceArtifacts,
    is AidenScreen.WorkspaceGit,
    AidenScreen.Usage,
    is AidenScreen.Settings,
    AidenScreen.Installations,
    AidenScreen.Machines,
    is AidenScreen.MachineDetail,
    AidenScreen.ScheduledTasks,
    AidenScreen.CatchUpFinished -> AidenScreenTransitionStyle.PUSH
}

/**
 * Picks the transition style for moving from [initial] to [target].
 *
 * On forward navigation, the incoming screen chooses the style (e.g. pushing [AidenScreen.PairDesktop]
 * rises as a [AidenScreenTransitionStyle.MODAL_COVER]). On back navigation, the departing screen
 * chooses the style so a modal cover dismisses downward and Search slides back toward the trailing edge.
 */
fun aidenSceneTransitionStyle(
    initial: AidenNavigationScene,
    target: AidenNavigationScene,
    isBack: Boolean
): AidenScreenTransitionStyle {
    val active = if (isBack) initial else target
    return when (active) {
        is AidenNavigationScene.Single -> aidenScreenTransitionStyle(active.screen)
        is AidenNavigationScene.ListDetail -> AidenScreenTransitionStyle.PUSH
    }
}
