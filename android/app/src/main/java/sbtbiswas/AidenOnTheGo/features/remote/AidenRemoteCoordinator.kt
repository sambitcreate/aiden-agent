package sbtbiswas.AidenOnTheGo.features.remote

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotSessionStore
import sbtbiswas.AidenOnTheGo.intents.AidenIntentCatalogStore
import sbtbiswas.AidenOnTheGo.intents.AidenIntentInstallationRecord
import sbtbiswas.AidenOnTheGo.intents.AidenIntentWorkspaceRecord
import sbtbiswas.AidenOnTheGo.models.*
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.persistence.AidenBotCache
import sbtbiswas.AidenOnTheGo.persistence.AidenChatCache
import sbtbiswas.AidenOnTheGo.persistence.AidenVisualDocumentCache
import sbtbiswas.AidenOnTheGo.persistence.AidenChatDraftStore
import sbtbiswas.AidenOnTheGo.persistence.AidenInstallationStore
import sbtbiswas.AidenOnTheGo.persistence.AidenModelPreferenceStore
import sbtbiswas.AidenOnTheGo.persistence.AidenProductNavigationStore
import sbtbiswas.AidenOnTheGo.persistence.AidenReadSnapshotCache
import sbtbiswas.AidenOnTheGo.persistence.AidenReadSnapshotKeys
import sbtbiswas.AidenOnTheGo.persistence.AidenScheduledTaskCache
import sbtbiswas.AidenOnTheGo.persistence.AidenUsageCache
import sbtbiswas.AidenOnTheGo.persistence.AidenWorkspaceArchiveStore
import sbtbiswas.AidenOnTheGo.persistence.AidenWorkspaceEnvironmentCache
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteContractException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteProtocol
import kotlinx.serialization.builtins.ListSerializer
import okhttp3.OkHttpClient
import java.io.File
import java.util.UUID

/**
 * Why the active computer can't be reached. [pairAgain] offers the pairing screen: the pairing is
 * kept, but only a new one can reach this computer again.
 */
data class AidenConnectionIssue(val title: String, val message: String, val canRetry: Boolean, val pairAgain: Boolean = false) {
    companion object {
        private val pairingRequired =
            AidenConnectionIssue("Pairing required", "Open Connections on the computer and pair this device again.", canRetry = false, pairAgain = true)

        fun classify(error: Throwable): AidenConnectionIssue = when {
            error is javax.net.ssl.SSLException || error === AidenRemoteClientException.MissingTrustConfiguration ->
                AidenConnectionIssue("Verify this computer", "The computer's secure identity could not be verified. Check it on the desktop and pair again if its identity changed.", false)
            error === AidenRemoteClientException.MissingCredential -> pairingRequired
            // The computer no longer knows this device (its records were reset or pruned). Retrying
            // can't help, and only a decoded answer says so: an unreadable 401 stays retryable.
            error is AidenRemoteClientException.Server && error.statusCode == 401 && error.isDecodedEnvelope &&
                error.body.code == sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorCode.AUTHENTICATION_REQUIRED -> pairingRequired
            else -> classifyTransport(error)
        }

        private fun classifyTransport(error: Throwable): AidenConnectionIssue = when (error) {
            is sbtbiswas.AidenOnTheGo.protocol.AidenRemoteContractException ->
                AidenConnectionIssue("Update required", "The computer returned data this app cannot use. Update Aiden on both devices, then retry.", true)
            is java.net.SocketTimeoutException ->
                AidenConnectionIssue("Computer did not answer", "Check that Aiden is running on the computer and try again.", true)
            is java.net.UnknownHostException, is java.net.NoRouteToHostException ->
                AidenConnectionIssue("Check the network", "Check Wi-Fi or cellular data and Tailscale if you use it. Saved conversations remain available.", true)
            else -> AidenConnectionIssue("Computer unavailable", "Check that Aiden is running and both devices can reach the same network or Tailscale, then retry.", true)
        }
    }
}
/**
 * The opt-in grants this phone asks a Mac for, each only from a Mac that announces its
 * feature, in this order. Older Macs never announce the newer features, so they never see the
 * phone-scoped subsets requested.
 */
private val AIDEN_PROGRESS_GRANTS: List<Pair<(AidenServer) -> Boolean, List<AidenRemoteCapability>>> = listOf(
    // Contract revision 32: native conversation app control panels.
    AidenServer::supportsChatUiPanels to listOf(AidenRemoteCapability.APP_CONTROLS_READ, AidenRemoteCapability.APP_CONTROLS_RESPOND),
    AidenServer::supportsChatTasks to listOf(AidenRemoteCapability.TASKS_READ),
    AidenServer::supportsChatAgents to listOf(AidenRemoteCapability.AGENTS_READ),
    AidenServer::supportsQuestionPrompts to listOf(AidenRemoteCapability.QUESTIONS_RESPOND),
    AidenServer::supportsChatSkills to listOf(AidenRemoteCapability.SKILLS_INVOKE),
    // Contract revision 24: the phone-scoped run subset.
    AidenServer::supportsPhoneRunControl to AidenRemoteCapability.PHONE_RUNS,
    // Contract revision 26: the phone simulator grant.
    AidenServer::supportsMobileSimulators to AidenRemoteCapability.PHONE_SIMULATORS,
    // Contract revision 27: memory and routine proposal cards.
    AidenServer::offersBotCards to AidenRemoteCapability.PHONE_BOT_CARDS,
    // Contract revision 30: activity frames and Chat activity.
    AidenServer::offersBotActivity to AidenRemoteCapability.PHONE_BOT_ACTIVITY
)

/**
 * What to ask [server] for: each grant whose feature the Mac announces and that [installation]
 * doesn't already hold. A grant left over from an older pairing is never asked for, or trusted,
 * without its feature.
 */
internal fun aidenProgressCapabilitiesToRequest(
    server: AidenServer,
    installation: AidenInstallation
): List<AidenRemoteCapability> =
    AIDEN_PROGRESS_GRANTS
        .filter { (announced, _) -> announced(server) }
        .flatMap { (_, grants) -> grants }
        .filterNot { installation.hasNegotiatedAccess(it) }
        .distinct()

/**
 * Revision 37: a Mac that offers `bot:handoffs` in `serverCapabilities` is asked for it, in a
 * call of its own after the progress grants, unless [installation] already holds it. Revision 40:
 * `bot:handoff-notes` joins that call only when the Mac offers it too, so a Mac on an earlier
 * revision still grants hand-offs, and a phone that holds them asks for the notes alone once its Mac updates.
 * Revision 43's `bot:handoff-on-mac` joins the same way.
 */
internal fun aidenBotHandoffGrantsToRequest(server: AidenServer, installation: AidenInstallation): List<AidenRemoteCapability> {
    if (!server.offersBotHandoffs) return emptyList()
    val offered = listOfNotNull(
        AidenRemoteCapability.BOT_HANDOFFS,
        AidenRemoteCapability.BOT_HANDOFF_NOTES.takeIf { server.offersBotHandoffNotes },
        AidenRemoteCapability.BOT_HANDOFF_ON_MAC.takeIf { server.offersBotHandoffOnMac }
    )
    return offered.filterNot { server.capabilities.contains(it) || installation.hasNegotiatedAccess(it) }
}

internal fun aidenShouldRequestBotHandoffs(server: AidenServer, installation: AidenInstallation): Boolean =
    aidenBotHandoffGrantsToRequest(server, installation).isNotEmpty()

/**
 * Revision 39: a Mac that offers `schedule:cards` in `serverCapabilities` is asked
 * for it, in a call of its own after every other negotiation, unless [installation] already holds it.
 */
internal fun aidenShouldRequestScheduleCards(server: AidenServer, installation: AidenInstallation): Boolean =
    aidenShouldRequestSoloCapability(AidenRemoteCapability.SCHEDULE_CARDS, server, installation)

/**
 * Revision 45: a Mac that offers `bot:images` in `serverCapabilities` is asked for it, in a call
 * of its own after `schedule:cards`, unless [installation] already holds it.
 */
internal fun aidenShouldRequestBotImages(server: AidenServer, installation: AidenInstallation): Boolean =
    aidenShouldRequestSoloCapability(AidenRemoteCapability.BOT_IMAGES, server, installation)

/**
 * Revision 57: allow lists are offered and negotiated alone, preserving the existing grants.
 */
internal suspend fun aidenRequestBotAllowed(
    client: AidenRemoteClient, server: AidenServer, installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? = aidenRequestCapabilitiesAlone(
    if (aidenShouldRequestSoloCapability(AidenRemoteCapability.BOT_ALLOWED, server, installation)) listOf(AidenRemoteCapability.BOT_ALLOWED) else emptyList(),
    client, stillCurrent
)

internal suspend fun aidenRequestBotPlans(
    client: AidenRemoteClient, server: AidenServer, installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? = aidenRequestCapabilitiesAlone(
    if (aidenShouldRequestSoloCapability(AidenRemoteCapability.BOT_PLANS, server, installation)) listOf(AidenRemoteCapability.BOT_PLANS) else emptyList(),
    client, stillCurrent
)

/**
 * Revision 61 (provisional): `approval:cards`, `approvals:settings`, `bot:settings-changes`,
 * `bot:suggestions` and `bot:templates`, each asked for alone when the Mac lists it in
 * `serverCapabilities` and this pairing doesn't hold it, so a Mac that refuses one name keeps the
 * rest. Without a grant the phone keeps the screens it had.
 */
internal fun aidenBotUxCapabilitiesToRequest(server: AidenServer, installation: AidenInstallation): List<AidenRemoteCapability> =
    AidenRemoteCapability.BOT_UX.filter { aidenShouldRequestSoloCapability(it, server, installation) }

internal suspend fun aidenRequestBotUxCapability(
    capability: AidenRemoteCapability,
    client: AidenRemoteClient, server: AidenServer, installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? {
    require(capability in AidenRemoteCapability.BOT_UX)
    return aidenRequestCapabilitiesAlone(
        if (aidenShouldRequestSoloCapability(capability, server, installation)) listOf(capability) else emptyList(),
        client, stillCurrent
    )
}

/**
 * Revision 69: `approval:plain-words`, asked for alone after the revision-61
 * opt-ins when the Mac lists it. The Mac adds the words only beside `approval:cards`, so a refusal
 * leaves the typed card as it was.
 */
internal suspend fun aidenRequestApprovalPlainWords(
    client: AidenRemoteClient, server: AidenServer, installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? = aidenRequestCapabilitiesAlone(
    if (aidenShouldRequestSoloCapability(AidenRemoteCapability.APPROVAL_PLAIN_WORDS, server, installation)) {
        listOf(AidenRemoteCapability.APPROVAL_PLAIN_WORDS)
    } else emptyList(),
    client, stillCurrent
)

/**
 * Revision 71: `bot:last-active` or `bot:memory-text`, asked for alone after `approval:plain-words`
 * when the Mac lists it and [installation] doesn't hold it. A Mac that refuses it (400 or 404)
 * leaves the pairing as it was; its Bot list and memory cards then come as before.
 */
internal suspend fun aidenRequestRevision71Capability(
    capability: AidenRemoteCapability,
    client: AidenRemoteClient, server: AidenServer, installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? = aidenRequestCapabilitiesAlone(
    if (capability in AidenRemoteCapability.PHONE_REVISION_71 &&
        aidenShouldRequestSoloCapability(capability, server, installation)
    ) listOf(capability) else emptyList(),
    client, stillCurrent
)

/**
 * Revision 73: `agents:worktrees`, asked for alone when the host offers it so delegated agent
 * roster entries carry sanitized, host-path-free worktree summaries beside `agents:read`.
 */
internal suspend fun aidenRequestAgentsWorktrees(
    client: AidenRemoteClient, server: AidenServer, installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? = aidenRequestCapabilitiesAlone(
    if (aidenShouldRequestSoloCapability(AidenRemoteCapability.AGENTS_WORKTREES, server, installation)) {
        listOf(AidenRemoteCapability.AGENTS_WORKTREES)
    } else emptyList(),
    client, stillCurrent
)

/**
 * Revision 73: `agents:background-v1`, asked for alone when the host offers it so delegated agent
 * roster entries carry live background agents and optional `execution` beside `agents:read`.
 */
internal suspend fun aidenRequestAgentsBackgroundV1(
    client: AidenRemoteClient, server: AidenServer, installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? = aidenRequestCapabilitiesAlone(
    if (aidenShouldRequestSoloCapability(AidenRemoteCapability.AGENTS_BACKGROUND_V1, server, installation)) {
        listOf(AidenRemoteCapability.AGENTS_BACKGROUND_V1)
    } else emptyList(),
    client, stillCurrent
)

/**
 * Revision 73: `agents:control-v1`, asked for alone when the host offers it so paired phones can
 * steer, retry, detach, and discard retained worktrees of delegated agents.
 */
internal suspend fun aidenRequestAgentsControlV1(
    client: AidenRemoteClient, server: AidenServer, installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? = aidenRequestCapabilitiesAlone(
    if (aidenShouldRequestSoloCapability(AidenRemoteCapability.AGENTS_CONTROL_V1, server, installation)) {
        listOf(AidenRemoteCapability.AGENTS_CONTROL_V1)
    } else emptyList(),
    client, stillCurrent
)

/**
 * Revision 73: `agents:questions-v1`, asked for alone when the host offers it so paired phones can
 * observe `pendingQuestion` on blocked delegated agents and reply via `/questions/{questionId}/answer`.
 */
internal suspend fun aidenRequestAgentsQuestionsV1(
    client: AidenRemoteClient, server: AidenServer, installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? = aidenRequestCapabilitiesAlone(
    if (aidenShouldRequestSoloCapability(AidenRemoteCapability.AGENTS_QUESTIONS_V1, server, installation)) {
        listOf(AidenRemoteCapability.AGENTS_QUESTIONS_V1)
    } else emptyList(),
    client, stillCurrent
)

/**
 * Revision 73: `agents:acceptance-v1`, asked for alone when the host offers it so paired phones can
 * observe the `verifying` milestone and closed-enum `acceptanceStatus` on delegated agents.
 */
internal suspend fun aidenRequestAgentsAcceptanceV1(
    client: AidenRemoteClient, server: AidenServer, installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? = aidenRequestCapabilitiesAlone(
    if (aidenShouldRequestSoloCapability(AidenRemoteCapability.AGENTS_ACCEPTANCE_V1, server, installation)) {
        listOf(AidenRemoteCapability.AGENTS_ACCEPTANCE_V1)
    } else emptyList(),
    client, stillCurrent
)

/**
 * Revision 73: `agents:custom-v1`, asked for alone when the host offers it so paired phones can
 * display sanitized custom agent slugs (`agentName`) on delegated agents.
 */
internal suspend fun aidenRequestAgentsCustomV1(
    client: AidenRemoteClient, server: AidenServer, installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? = aidenRequestCapabilitiesAlone(
    if (aidenShouldRequestSoloCapability(AidenRemoteCapability.AGENTS_CUSTOM_V1, server, installation)) {
        listOf(AidenRemoteCapability.AGENTS_CUSTOM_V1)
    } else emptyList(),
    client, stillCurrent
)

/**
 * Revision 73: `agents:usage-v1`, asked for alone when the host offers it so paired phones can
 * display sanitized model label, effort, and cumulative numeric usage on delegated agents.
 */
internal suspend fun aidenRequestAgentsUsageV1(
    client: AidenRemoteClient, server: AidenServer, installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? = aidenRequestCapabilitiesAlone(
    if (aidenShouldRequestSoloCapability(AidenRemoteCapability.AGENTS_USAGE_V1, server, installation)) {
        listOf(AidenRemoteCapability.AGENTS_USAGE_V1)
    } else emptyList(),
    client, stillCurrent
)

/**
 * Revision 73: `agents:watchdog-v1`, asked for alone when the host offers it so paired phones can
 * display the closed `watchdogStatus` enum on delegated agents.
 */
internal suspend fun aidenRequestAgentsWatchdogV1(
    client: AidenRemoteClient, server: AidenServer, installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? = aidenRequestCapabilitiesAlone(
    if (aidenShouldRequestSoloCapability(AidenRemoteCapability.AGENTS_WATCHDOG_V1, server, installation)) {
        listOf(AidenRemoteCapability.AGENTS_WATCHDOG_V1)
    } else emptyList(),
    client, stillCurrent
)

/**
 * Revision 73: `agents:workflows-v1`, asked for alone when the host offers it so paired phones can
 * display declarative workflow lane/stage progress and workflow milestones on delegated agents.
 */
internal suspend fun aidenRequestAgentsWorkflowsV1(
    client: AidenRemoteClient, server: AidenServer, installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? = aidenRequestCapabilitiesAlone(
    if (aidenShouldRequestSoloCapability(AidenRemoteCapability.AGENTS_WORKFLOWS_V1, server, installation)) {
        listOf(AidenRemoteCapability.AGENTS_WORKFLOWS_V1)
    } else emptyList(),
    client, stillCurrent
)

/**
 * Revision 73: `agents:workflow-resume-v1`, asked for alone when the host offers it so paired phones
 * can display `"stage_reused"` milestones, `canResumeWorkflow`, and call `/workflows/{workflowId}/resume`.
 */
internal suspend fun aidenRequestAgentsWorkflowResumeV1(
    client: AidenRemoteClient, server: AidenServer, installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? = aidenRequestCapabilitiesAlone(
    if (aidenShouldRequestSoloCapability(AidenRemoteCapability.AGENTS_WORKFLOW_RESUME_V1, server, installation)) {
        listOf(AidenRemoteCapability.AGENTS_WORKFLOW_RESUME_V1)
    } else emptyList(),
    client, stillCurrent
)

internal fun aidenShouldRequestBotAccessRequests(server: AidenServer, installation: AidenInstallation): Boolean =
    aidenShouldRequestSoloCapability(AidenRemoteCapability.BOT_ACCESS_REQUESTS, server, installation)

internal suspend fun aidenRequestBotAccessRequests(
    client: AidenRemoteClient, server: AidenServer, installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? = aidenRequestCapabilitiesAlone(
    if (aidenShouldRequestBotAccessRequests(server, installation)) listOf(AidenRemoteCapability.BOT_ACCESS_REQUESTS) else emptyList(),
    client, stillCurrent
)

internal fun aidenShouldRequestBotIssues(server: AidenServer, installation: AidenInstallation): Boolean =
    aidenShouldRequestSoloCapability(AidenRemoteCapability.BOT_ISSUES, server, installation)

/**
 * Revision 49: a Mac that offers `chat:jobs` in `serverCapabilities` is asked for it, in a call
 * of its own after `bot:issues`, unless [installation] already holds it.
 */
internal fun aidenShouldRequestChatJobs(server: AidenServer, installation: AidenInstallation): Boolean =
    aidenShouldRequestSoloCapability(AidenRemoteCapability.CHAT_JOBS, server, installation)

/**
 * Revision 50: a Mac that offers `attachments:raw` in `serverCapabilities` is asked for it, in a
 * call of its own after `chat:jobs`, unless [installation] already holds it.
 */
internal fun aidenShouldRequestRawUploads(server: AidenServer, installation: AidenInstallation): Boolean =
    aidenShouldRequestSoloCapability(AidenRemoteCapability.ATTACHMENTS_RAW, server, installation)

/**
 * Revision 53: a Mac that offers `chat:new-worktree` in `serverCapabilities` is asked for it, in a
 * call of its own after `attachments:raw`, unless [installation] already holds it.
 */
internal fun aidenShouldRequestChatNewWorktree(server: AidenServer, installation: AidenInstallation): Boolean =
    aidenShouldRequestSoloCapability(AidenRemoteCapability.CHAT_NEW_WORKTREE, server, installation)

/**
 * Revision 64: a Mac that offers `chat:continue-in-new-chat` in `serverCapabilities` is asked for
 * it, in a call of its own after `chat:new-worktree`, unless [installation] already holds it.
 */
internal fun aidenShouldRequestChatContinueInNewChat(server: AidenServer, installation: AidenInstallation): Boolean =
    aidenShouldRequestSoloCapability(AidenRemoteCapability.CHAT_CONTINUE_IN_NEW_CHAT, server, installation)

/**
 * Revision 65: a Mac that offers `stream:snapshot-reasons` in `serverCapabilities` is asked for it
 * alone after `chat:continue-in-new-chat`, unless [installation] already holds it.
 */
internal fun aidenShouldRequestStreamSnapshotReasons(server: AidenServer, installation: AidenInstallation): Boolean =
    aidenShouldRequestSoloCapability(AidenRemoteCapability.STREAM_SNAPSHOT_REASONS, server, installation)

/**
 * Revision 68: a Mac that offers `bot:needs-you` in `serverCapabilities` is asked for it alone
 * after `stream:snapshot-reasons`, unless [installation] already holds it.
 */
internal fun aidenShouldRequestBotNeedsYou(server: AidenServer, installation: AidenInstallation): Boolean =
    aidenShouldRequestSoloCapability(AidenRemoteCapability.BOT_NEEDS_YOU, server, installation)

private fun aidenShouldRequestSoloCapability(
    capability: AidenRemoteCapability,
    server: AidenServer,
    installation: AidenInstallation
): Boolean =
    server.serverCapabilities?.contains(capability) == true &&
        !server.capabilities.contains(capability) &&
        !installation.hasNegotiatedAccess(capability)

/** What asking a Mac for one solo grant came to: its fresh `/server`, and the grants to keep once it lists them all. */
internal data class AidenSoloCapabilityNegotiation(val server: AidenServer, val granted: List<AidenRemoteCapability>?)

/**
 * Revision 37: asks [server] for `bot:handoffs` (and, revision 40, `bot:handoff-notes` when it
 * offers them) in a call of its own (`accepts` names nothing else), then reads `/server` again. Returns null when nothing was asked, the Mac refused (a 400
 * or 404 only means it can't grant it), the read failed, or the pairing changed while it ran
 * ([stillCurrent]). [AidenSoloCapabilityNegotiation.granted] is set only once the Mac's own
 * `serverCapabilities` lists every grant it returned. A 401 or a revoked credential is rethrown.
 */
internal suspend fun aidenRequestBotHandoffs(
    client: AidenRemoteClient,
    server: AidenServer,
    installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? =
    aidenRequestCapabilitiesAlone(aidenBotHandoffGrantsToRequest(server, installation), client, stillCurrent)

/**
 * Revision 39: asks [server] for `schedule:cards` alone, exactly as
 * [aidenRequestBotHandoffs] asks for `bot:handoffs`. A Mac that refuses it (400 or 404) leaves
 * the pairing as it was; scheduled-task approvals then show the plain summary card.
 */
internal suspend fun aidenRequestScheduleCards(
    client: AidenRemoteClient,
    server: AidenServer,
    installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? =
    aidenRequestCapabilitiesAlone(
        if (aidenShouldRequestScheduleCards(server, installation)) listOf(AidenRemoteCapability.SCHEDULE_CARDS) else emptyList(),
        client,
        stillCurrent
    )

/**
 * Revision 45: asks [server] for `bot:images` alone, exactly as [aidenRequestScheduleCards] asks
 * for `schedule:cards`. A Mac that refuses it (400 or 404) leaves the pairing as it was; its Bots'
 * shared images then read as a line that says to open the chat on the Mac.
 */
internal suspend fun aidenRequestBotImages(
    client: AidenRemoteClient,
    server: AidenServer,
    installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? =
    aidenRequestCapabilitiesAlone(
        if (aidenShouldRequestBotImages(server, installation)) listOf(AidenRemoteCapability.BOT_IMAGES) else emptyList(),
        client,
        stillCurrent
    )

internal suspend fun aidenRequestBotPeers(client: AidenRemoteClient, server: AidenServer,
    installation: AidenInstallation, stillCurrent: () -> Boolean = { true }): AidenSoloCapabilityNegotiation? =
    aidenRequestCapabilitiesAlone(if (aidenShouldRequestSoloCapability(AidenRemoteCapability.BOT_PEERS, server, installation))
        listOf(AidenRemoteCapability.BOT_PEERS) else emptyList(), client, stillCurrent)

/** Revision 59: routine-only model choices negotiate separately; no feature token. */
internal suspend fun aidenRequestBotRoutineModels(client: AidenRemoteClient, server: AidenServer,
    installation: AidenInstallation, stillCurrent: () -> Boolean = { true }): AidenSoloCapabilityNegotiation? =
    aidenRequestCapabilitiesAlone(if (aidenShouldRequestSoloCapability(AidenRemoteCapability.BOT_ROUTINE_MODELS, server, installation))
        listOf(AidenRemoteCapability.BOT_ROUTINE_MODELS) else emptyList(), client, stillCurrent)

/** Revision 59: task text is exposed only after this isolated capability negotiation. */
internal suspend fun aidenRequestBotOpenWork(client: AidenRemoteClient, server: AidenServer,
    installation: AidenInstallation, stillCurrent: () -> Boolean = { true }): AidenSoloCapabilityNegotiation? =
    aidenRequestCapabilitiesAlone(if (aidenShouldRequestSoloCapability(AidenRemoteCapability.BOT_OPEN_WORK, server, installation))
        listOf(AidenRemoteCapability.BOT_OPEN_WORK) else emptyList(), client, stillCurrent)

/** Revision 59: watches are negotiated alone only when the host offers them. */
internal suspend fun aidenRequestBotWatches(
    client: AidenRemoteClient,
    server: AidenServer,
    installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? = aidenRequestCapabilitiesAlone(
    if (aidenShouldRequestSoloCapability(AidenRemoteCapability.BOT_WATCHES, server, installation))
        listOf(AidenRemoteCapability.BOT_WATCHES) else emptyList(), client, stillCurrent
)

/**
 * Revision 42: asks [server] for `bot:issues` alone, exactly as
 * [aidenRequestScheduleCards] asks for `schedule:cards`. A Mac that refuses it (400 or 404)
 * leaves the pairing as it was; the Bot chat then shows no issue cards.
 */
internal suspend fun aidenRequestBotIssues(
    client: AidenRemoteClient,
    server: AidenServer,
    installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? =
    aidenRequestCapabilitiesAlone(
        if (aidenShouldRequestBotIssues(server, installation)) listOf(AidenRemoteCapability.BOT_ISSUES) else emptyList(),
        client,
        stillCurrent
    )

/**
 * Revision 49: asks [server] for `chat:jobs` alone, exactly as [aidenRequestScheduleCards] asks
 * for `schedule:cards`. A Mac that refuses it (400 or 404) leaves the pairing as it was; its chats
 * then show no background jobs on this phone.
 */
internal suspend fun aidenRequestChatJobs(
    client: AidenRemoteClient,
    server: AidenServer,
    installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? =
    aidenRequestCapabilitiesAlone(
        if (aidenShouldRequestChatJobs(server, installation)) listOf(AidenRemoteCapability.CHAT_JOBS) else emptyList(),
        client,
        stillCurrent
    )

/**
 * Revision 50: asks [server] for `attachments:raw` alone. A Mac that refuses it (400 or 404)
 * leaves the pairing as it was; pictures then go as base64 inside JSON, as before.
 */
internal suspend fun aidenRequestRawUploads(
    client: AidenRemoteClient,
    server: AidenServer,
    installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? =
    aidenRequestCapabilitiesAlone(
        if (aidenShouldRequestRawUploads(server, installation)) listOf(AidenRemoteCapability.ATTACHMENTS_RAW) else emptyList(),
        client,
        stillCurrent
    )

/**
 * Revision 53: asks [server] for `chat:new-worktree` alone, exactly as [aidenRequestScheduleCards]
 * asks for `schedule:cards`. A Mac that refuses it (400 or 404) leaves the pairing as it was; its
 * new chats then show no New worktree chip on this phone.
 */
internal suspend fun aidenRequestChatNewWorktree(
    client: AidenRemoteClient,
    server: AidenServer,
    installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? =
    aidenRequestCapabilitiesAlone(
        if (aidenShouldRequestChatNewWorktree(server, installation)) listOf(AidenRemoteCapability.CHAT_NEW_WORKTREE) else emptyList(),
        client,
        stillCurrent
    )

/**
 * Revision 64: asks [server] for `chat:continue-in-new-chat` alone. A Mac that refuses it (400 or
 * 404) leaves the pairing as it was; a chat whose folder is gone then shows only the Mac's reason.
 */
internal suspend fun aidenRequestChatContinueInNewChat(
    client: AidenRemoteClient,
    server: AidenServer,
    installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? =
    aidenRequestCapabilitiesAlone(
        if (aidenShouldRequestChatContinueInNewChat(server, installation)) {
            listOf(AidenRemoteCapability.CHAT_CONTINUE_IN_NEW_CHAT)
        } else emptyList(),
        client,
        stillCurrent
    )

/**
 * Revision 65: asks [server] for `stream:snapshot-reasons` alone. A Mac that refuses it (400 or
 * 404) leaves the pairing as it was; snapshots then carry the legacy three-key payload.
 */
internal suspend fun aidenRequestStreamSnapshotReasons(
    client: AidenRemoteClient,
    server: AidenServer,
    installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? =
    aidenRequestCapabilitiesAlone(
        if (aidenShouldRequestStreamSnapshotReasons(server, installation)) {
            listOf(AidenRemoteCapability.STREAM_SNAPSHOT_REASONS)
        } else emptyList(),
        client,
        stillCurrent
    )

/**
 * Revision 68: asks [server] for `bot:needs-you` alone. A Mac that refuses it (400 or 404) leaves
 * the pairing as it was; its Bot list then never says a Bot needs the person.
 */
internal suspend fun aidenRequestBotNeedsYou(
    client: AidenRemoteClient,
    server: AidenServer,
    installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? =
    aidenRequestCapabilitiesAlone(
        if (aidenShouldRequestBotNeedsYou(server, installation)) {
            listOf(AidenRemoteCapability.BOT_NEEDS_YOU)
        } else emptyList(),
        client,
        stillCurrent
    )

internal suspend fun aidenRequestBotMessaging(
    client: AidenRemoteClient,
    server: AidenServer,
    installation: AidenInstallation,
    stillCurrent: () -> Boolean = { true }
): AidenSoloCapabilityNegotiation? = aidenRequestCapabilitiesAlone(
    if (aidenShouldRequestSoloCapability(AidenRemoteCapability.BOT_MESSAGING, server, installation))
        listOf(AidenRemoteCapability.BOT_MESSAGING) else emptyList(), client, stillCurrent
)

private suspend fun aidenRequestCapabilitiesAlone(
    missing: List<AidenRemoteCapability>,
    client: AidenRemoteClient,
    stillCurrent: () -> Boolean
): AidenSoloCapabilityNegotiation? {
    if (!stillCurrent() || missing.isEmpty()) return null
    return try {
        val complete = client.updateDeviceCapabilities(missing)
        if (!stillCurrent()) return null
        val refreshed = client.server()
        if (!stillCurrent()) return null
        val listed = refreshed.serverCapabilities
        AidenSoloCapabilityNegotiation(refreshed, complete.takeIf { listed != null && listed.containsAll(complete) })
    } catch (error: CancellationException) {
        throw error
    } catch (error: AidenRemoteClientException.Server) {
        if (error.statusCode == 401 ||
            error.body.code == sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorCode.CREDENTIAL_REVOKED
        ) throw error
        null
    } catch (_: Exception) {
        null
    }
}

/**
 * One pairing: the Mac, this phone's device id there, and when it was made. Unpairing and
 * pairing the same Mac again is another pairing, so nothing started for the old one lands in
 * the new one.
 */
data class AidenPairingIdentity(val instanceId: String, val deviceId: String, val pairedAt: java.time.Instant)

val AidenInstallation.pairing: AidenPairingIdentity
    get() = AidenPairingIdentity(instanceId, deviceId, createdAt)

enum class AidenConnectionState {
    NEEDS_PAIRING,
    CONNECTING,
    CONNECTED,
    OFFLINE
}

class AidenRemoteCoordinator(
    val installationStore: AidenInstallationStore,
    storageDir: File,
    private val chatCache: AidenChatCache = AidenChatCache(storageDir),
    private val draftStore: AidenChatDraftStore = AidenChatDraftStore(storageDir),
    private val navigationStore: AidenProductNavigationStore = AidenProductNavigationStore(storageDir),
    private val intentCatalogStore: AidenIntentCatalogStore? = null,
    private val scope: CoroutineScope = CoroutineScope(Dispatchers.Main + Job()),
    /** Where unsent Bot messages wait on disk; the app passes `noBackupFilesDir` so they never reach a backup. */
    botOutboxDir: File = storageDir,
    /** Runs the Bot outbox's disk work in order; null uses its own thread. Tests hold it to order a read against a switch. */
    botOutboxIo: java.util.concurrent.Executor? = null,
    /** Saved visual viewer documents; the app passes a directory under `cacheDir`. */
    visualDocumentDir: File = File(storageDir, "visual_documents"),
    /** Where a browser recording waits while it plays (revision 46); the app passes a directory under `cacheDir`. */
    val browserRecordingDir: File = File(storageDir, "browser_recordings")
) {
    /** Visual viewer documents (revision 35), purged whenever a pairing is removed or revoked. */
    val visualDocumentCache = AidenVisualDocumentCache(visualDocumentDir)
    val archiveStore = AidenWorkspaceArchiveStore(storageDir)
    val workspaceCache = AidenWorkspaceEnvironmentCache(File(storageDir, "workspace_cache"))
    val scheduledCache = AidenScheduledTaskCache(File(storageDir, "scheduled_tasks_cache"))
    val usageCache = AidenUsageCache(File(storageDir, "usage_cache"))
    val botCache = AidenBotCache(storageDir)
    val botWatchJournals = sbtbiswas.AidenOnTheGo.persistence.AidenBotWatchJournalStore(installationStore.secureStore)
    val botPeerJournals = sbtbiswas.AidenOnTheGo.persistence.AidenBotWatchJournalStore(installationStore.secureStore, "bot-peers", 1088)
    val botRoutineControlJournals = sbtbiswas.AidenOnTheGo.persistence.AidenBotWatchJournalStore(installationStore.secureStore, "bot-routine-controls", 1088)
    val botOpenWorkJournals = sbtbiswas.AidenOnTheGo.persistence.AidenBotWatchJournalStore(installationStore.secureStore, "bot-open-work")
    /** Bot chats' last transcripts and unsent messages (R14, R17), purged with the pairing. */
    val botSessionStore = File(botOutboxDir, "BotOutbox-v1").let { dir ->
        botOutboxIo?.let { AidenBotSessionStore(dir, io = it) } ?: AidenBotSessionStore(dir)
    }
    val modelPreferenceStore = AidenModelPreferenceStore(storageDir)
    val readSnapshotCache = AidenReadSnapshotCache(File(storageDir, "read_snapshots"))
    private val workspaceListSerializer = ListSerializer(AidenWorkspace.serializer())

    private val _connectionState = MutableStateFlow(
        if (installationStore.activeInstallation == null) {
            AidenConnectionState.NEEDS_PAIRING
        } else {
            AidenConnectionState.CONNECTING
        }
    )
    val connectionState: StateFlow<AidenConnectionState> = _connectionState.asStateFlow()
    private val _connectionIssue = MutableStateFlow<AidenConnectionIssue?>(null)
    val connectionIssue: StateFlow<AidenConnectionIssue?> = _connectionIssue.asStateFlow()

    private val _serverInfo = MutableStateFlow<AidenServer?>(null)
    val serverInfo: StateFlow<AidenServer?> = _serverInfo.asStateFlow()

    private val _client = MutableStateFlow<AidenRemoteClient?>(null)
    val client: StateFlow<AidenRemoteClient?> = _client.asStateFlow()

    /**
     * The Mac's feature tokens: this connection's `/server` answer, else those the active pairing
     * saved from its last answer, else null for a pairing that never heard `/server`. Gates read
     * these so a connecting or cold open behaves like the last connected one instead of falling
     * to a legacy path.
     */
    fun knownServerFeatures(server: AidenServer? = _serverInfo.value): List<String>? =
        server?.features ?: installationStore.activeInstallation?.serverFeatures

    /** Revision 25: Bots open their durable session, read from [knownServerFeatures]. */
    fun supportsBotDurableSession(server: AidenServer? = _serverInfo.value): Boolean =
        knownServerFeatures(server)?.contains(AidenRemoteProtocol.BOT_DURABLE_SESSION_FEATURE) == true
    /** The client [refreshClient] last made, with the pairing it was made for. */
    @Volatile
    private var clientOwner: Pair<AidenPairingIdentity, AidenRemoteClient>? = null

    private val _workspaces = MutableStateFlow<List<AidenWorkspace>>(emptyList())
    val workspaces: StateFlow<List<AidenWorkspace>> = _workspaces.asStateFlow()

    private val _hasCompletedWorkspaceRefresh = MutableStateFlow(false)
    val hasCompletedWorkspaceRefresh: StateFlow<Boolean> = _hasCompletedWorkspaceRefresh.asStateFlow()

    private val _isMutating = MutableStateFlow(false)
    val isMutating: StateFlow<Boolean> = _isMutating.asStateFlow()

    private val _errorMessage = MutableStateFlow<String?>(null)
    val errorMessage: StateFlow<String?> = _errorMessage.asStateFlow()
    private var activationGeneration: Long = 0
    private var pinnedHttp: Pair<PinnedHttpKey, OkHttpClient>? = null

    private data class PinnedHttpKey(val serverSpkiSha256: String, val trust: AidenPairingTrust?, val endpoint: String)

    /**
     * One OkHttp client per pinned trust anchor. Retrying or re-activating the
     * same installation reuses its connection pool, dispatcher threads, and TLS
     * sessions instead of building a fresh client each time.
     */
    private fun pinnedHttpClient(installation: AidenInstallation): OkHttpClient {
        val key = PinnedHttpKey(installation.serverSpkiSha256, installation.pairingTrust, installation.endpoint)
        pinnedHttp?.let { (cachedKey, cached) -> if (cachedKey == key) return cached }
        return AidenRemoteClient.createOkHttpClient(key.serverSpkiSha256, key.trust, key.endpoint)
            .also { pinnedHttp = key to it }
    }

    val activeInstanceId: String?
        get() = installationStore.activeInstallation?.instanceId

    /** The pairing in use now, or null with none. */
    val activePairing: AidenPairingIdentity?
        get() = installationStore.activeInstallation?.pairing

    /** True while [pairing] is still the pairing in use. */
    fun holdsPairing(pairing: AidenPairingIdentity?): Boolean = pairing != null && activePairing == pairing

    /**
     * The client while it was made for [pairing] and [pairing] is still in use, or null. Right
     * after a switch the pairing in use changes before its client does; this never hands one
     * pairing's work the other pairing's client.
     */
    fun pairedClient(pairing: AidenPairingIdentity?): AidenRemoteClient? {
        val (owner, made) = clientOwner ?: return null
        return made.takeIf { owner == pairing && holdsPairing(pairing) && _client.value === made }
    }

    /**
     * Writes a Bot detail to the cache only while the pairing that was active when this was
     * made still is, so a save that finishes after an unpair or a re-pair never lands in
     * another pairing's cache.
     */
    fun pinnedBotCache(): (AidenBotDetail) -> Unit {
        val pairing = activePairing
        return { detail -> if (holdsPairing(pairing)) botCache.putBotDetail(detail) }
    }

    /**
     * Shows a Bot detail the Mac hasn't confirmed (an edit on its way, or a rollback) on every
     * screen without writing it to disk, pinned to the pairing like [pinnedBotCache].
     */
    fun pinnedBotShow(): (AidenBotDetail) -> Unit {
        val pairing = activePairing
        return { detail -> if (holdsPairing(pairing)) botCache.showBotDetail(detail) }
    }

    /**
     * Runs [block] on the coordinator's own scope, which outlives every screen. For work a
     * person started and may leave behind: a settings pick still saving after they back out.
     */
    fun launchDetached(block: suspend () -> Unit): Job {
        val entry = DetachedWork(activePairing)
        val job = scope.launch { block() }
        entry.job = job
        detachedWork += entry
        job.invokeOnCompletion { detachedWork.remove(entry) }
        return job
    }

    private class DetachedWork(val pairing: AidenPairingIdentity?) {
        lateinit var job: Job
    }

    private val detachedWork = java.util.concurrent.CopyOnWriteArrayList<DetachedWork>()

    /** Work started for one pairing doesn't run on for another, or for none. */
    private fun cancelDetachedWork(keep: (AidenPairingIdentity?) -> Boolean) {
        detachedWork.filterNot { keep(it.pairing) }.forEach { it.job.cancel() }
    }

    private val pairingMemos = mutableMapOf<Pair<AidenPairingIdentity?, String>, Any>()

    /** One [create]d object per pairing and [key], for state that must be shared across screens. */
    @Suppress("UNCHECKED_CAST")
    fun <T : Any> pairingMemo(key: String, create: () -> T): T =
        pairingMemos.getOrPut(activePairing to key) { create() } as T

    /** Both delete entry points keep cleanup bound to the pairing that accepted the deletion. */
    suspend fun deleteBot(client: AidenRemoteClient, botId: String, deleter: sbtbiswas.AidenOnTheGo.features.bots.AidenBotDeleter) {
        val pairing=activePairing ?: throw AidenRemoteClientException.InstallationChanged
        if(pairedClient(pairing) !== client) throw AidenRemoteClientException.InstallationChanged
        deleter.delete(client,botId)
        botPeerJournals.purgeBot(pairing.instanceId,pairing.deviceId,pairing.pairedAt,botId)
        botRoutineControlJournals.purgeBot(pairing.instanceId,pairing.deviceId,pairing.pairedAt,botId)
        pairingMemos.entries.removeAll { entry ->
            entry.key.first==pairing && ((entry.value as? sbtbiswas.AidenOnTheGo.features.bots.AidenBotRoutineModelsController)?.botId==botId ||
                (entry.value as? sbtbiswas.AidenOnTheGo.features.bots.AidenBotPeersController)?.botId==botId)
        }
    }

    /**
     * Whether the active pairing's Mac last announced `bot-activity-v1` and this phone holds
     * `bot:activity` (R21: the feature and the grant, both persisted). It stands in until
     * `/server` answers, so an offline open keeps the line, Steer and Queue, and Chat activity.
     */
    val cachedBotActivitySupported: Boolean
        get() = installationStore.activeInstallation?.cachedBotActivitySupported == true

    /**
     * True while [client] is still the active client of installation [instanceId]. A read
     * started before a pairing was removed, revoked, or switched must check this right before
     * it publishes or caches its response, so it can never recreate a purged cache.
     */
    fun holdsReadAuthority(client: AidenRemoteClient?, instanceId: String?): Boolean =
        client != null && instanceId != null && _client.value === client && activeInstanceId == instanceId

    /** Stores [value] in the read-snapshot cache only if the request still holds read authority. */
    fun <T> storeReadSnapshotIfCurrent(
        client: AidenRemoteClient?,
        instanceId: String?,
        key: String,
        value: T,
        serializer: kotlinx.serialization.KSerializer<T>
    ): Boolean {
        if (!holdsReadAuthority(client, instanceId)) return false
        readSnapshotCache.store(instanceId!!, key, value, serializer)
        return true
    }

    fun presentError(message: String) {
        _errorMessage.value = message
    }

    fun clearError() {
        _errorMessage.value = null
    }

    init {
        // No download or player belongs to this coordinator yet. Reclaim
        // leftovers from a prior process before admitting any current Play.
        purgeBrowserRecordings()
        scope.launch {
            installationStore.activeInstallationId.collect {
                refreshClient()
                refreshIntentCatalog()
            }
        }
    }

    fun refreshClient() {
        activationGeneration += 1
        val generation = activationGeneration
        val installation = installationStore.activeInstallation
        cancelDetachedWork { it != null && it == installation?.pairing }
        if (installation == null) {
            clientOwner = null
            _client.value = null
            _serverInfo.value = null
            _workspaces.value = emptyList()
            _hasCompletedWorkspaceRefresh.value = false
            _connectionState.value = AidenConnectionState.NEEDS_PAIRING
            return
        }

        val credential = installationStore.getCredential(installation)
        if (credential == null) {
            clientOwner = null
            _client.value = null
            _serverInfo.value = null
            _workspaces.value = emptyList()
            _hasCompletedWorkspaceRefresh.value = false
            _connectionState.value = AidenConnectionState.NEEDS_PAIRING
            return
        }

        val newClient = AidenRemoteClient(installation, credential, pinnedHttpClient(installation))
        botCache.activate(installation.instanceId, installation.deviceId)
        clientOwner = installation.pairing to newClient
        _client.value = newClient
        _serverInfo.value = null
        // The last Workspace list renders at once while the desktop is reached.
        _workspaces.value = cachedWorkspaces(installation.instanceId)
        _hasCompletedWorkspaceRefresh.value = false
        _connectionIssue.value = null
        _connectionState.value = AidenConnectionState.CONNECTING

        scope.launch {
            try {
                val server = newClient.server().requireInstance(installation)
                if (!isCurrent(generation, installation.id, newClient)) return@launch
                _connectionState.value = AidenConnectionState.CONNECTED
                val serverCapabilities = server.serverCapabilities ?: server.capabilities
                if (!serverCapabilities.contains(AidenRemoteCapability.SCHEDULE_READ)) {
                    scheduledCache.purge(installation.instanceId)
                }
                installationStore.updateServerCapabilities(
                    instanceId = installation.instanceId,
                    serverCapabilities = serverCapabilities,
                    serverName = server.name,
                    deviceCapabilities = server.capabilities,
                    serverFeatures = server.features
                )
                val progressServer = negotiateProgressCapabilities(
                    generation = generation,
                    installation = installation,
                    client = newClient,
                    server = server
                )
                // Revision 37: `bot:handoffs` goes in a call of its own, after the others. A Mac
                // that doesn't know a name refuses the whole batch, so asking for it with the
                // progress grants could cost this phone those grants on an older Mac.
                val handoffsServer = negotiateSoloCapability(
                    generation = generation,
                    installation = installation,
                    client = newClient,
                    server = progressServer,
                    request = ::aidenRequestBotHandoffs
                )
                // Revision 39: `schedule:cards` likewise goes alone, last. A Mac that refuses it
                // leaves every other grant in place; its approvals show the plain summary card.
                val scheduleCardsServer = negotiateSoloCapability(
                    generation = generation,
                    installation = installation,
                    client = newClient,
                    server = handoffsServer,
                    request = ::aidenRequestScheduleCards
                )
                // Revision 45: `bot:images` goes alone too, after the schedule card.
                val imagesServer = negotiateSoloCapability(
                    generation = generation,
                    installation = installation,
                    client = newClient,
                    server = scheduleCardsServer,
                    request = ::aidenRequestBotImages
                )
                // Revision 42: `bot:issues` goes alone too, so an older Mac that refuses the
                // name never costs this phone its other grants.
                val issuesServer = negotiateSoloCapability(
                    generation = generation,
                    installation = installation,
                    client = newClient,
                    server = imagesServer,
                    request = ::aidenRequestBotIssues
                )
                // Revision 49: `chat:jobs` goes alone too.
                val accessServer = negotiateSoloCapability(
                    generation = generation, installation = installation, client = newClient,
                    server = issuesServer, request = ::aidenRequestBotAccessRequests
                )
                val plansServer = negotiateSoloCapability(
                    generation = generation, installation = installation, client = newClient,
                    server = accessServer, request = ::aidenRequestBotPlans
                )
                val jobsServer = negotiateSoloCapability(
                    generation = generation,
                    installation = installation,
                    client = newClient,
                    server = plansServer,
                    request = ::aidenRequestChatJobs
                )
                // Revision 50: `attachments:raw` goes alone too.
                val rawUploadsServer = negotiateSoloCapability(
                    generation = generation,
                    installation = installation,
                    client = newClient,
                    server = jobsServer,
                    request = ::aidenRequestRawUploads
                )
                // Revision 53: `chat:new-worktree` goes alone too.
                val worktreeServer = negotiateSoloCapability(
                    generation = generation,
                    installation = installation,
                    client = newClient,
                    server = rawUploadsServer,
                    request = ::aidenRequestChatNewWorktree
                )
                // Revision 64: `chat:continue-in-new-chat` goes alone too.
                val continueServer = negotiateSoloCapability(
                    generation = generation,
                    installation = installation,
                    client = newClient,
                    server = worktreeServer,
                    request = ::aidenRequestChatContinueInNewChat
                )
                // Revision 65: `stream:snapshot-reasons` goes alone too.
                val snapshotReasonsServer = negotiateSoloCapability(
                    generation = generation,
                    installation = installation,
                    client = newClient,
                    server = continueServer,
                    request = ::aidenRequestStreamSnapshotReasons
                )
                // Revision 68: `bot:needs-you` goes alone too.
                val needsYouServer = negotiateSoloCapability(
                    generation = generation,
                    installation = installation,
                    client = newClient,
                    server = snapshotReasonsServer,
                    request = ::aidenRequestBotNeedsYou
                )
                // Revision 59: `bot:watches` goes alone, without another feature token.
                val watchesServer = negotiateSoloCapability(
                    generation = generation, installation = installation, client = newClient,
                    server = needsYouServer, request = ::aidenRequestBotWatches
                )
                val openWorkServer = negotiateSoloCapability(generation = generation, installation = installation,
                    client = newClient, server = watchesServer, request = ::aidenRequestBotOpenWork)
                val modelServer = negotiateSoloCapability(generation = generation, installation = installation,
                    client = newClient, server = openWorkServer, request = ::aidenRequestBotRoutineModels)
                val peersServer = negotiateSoloCapability(generation = generation, installation = installation,
                    client = newClient, server = modelServer, request = ::aidenRequestBotPeers)
                val messagingServer = negotiateSoloCapability(
                    generation = generation,
                    installation = installation,
                    client = newClient,
                    server = peersServer,
                    request = ::aidenRequestBotMessaging
                )
                var negotiatedServer = negotiateSoloCapability(generation, installation, newClient, messagingServer, ::aidenRequestBotAllowed)
                // Revision 61: each Bot UX grant goes alone.
                for (capability in AidenRemoteCapability.BOT_UX) {
                    negotiatedServer = negotiateSoloCapability(generation, installation, newClient, negotiatedServer) { c, s, i, current ->
                        aidenRequestBotUxCapability(capability, c, s, i, current)
                    }
                }
                // Revision 69: the command's plain words, alone, after the card itself.
                negotiatedServer = negotiateSoloCapability(generation, installation, newClient, negotiatedServer, ::aidenRequestApprovalPlainWords)
                // Revision 71: Bot recency and memory text, each alone.
                for (capability in AidenRemoteCapability.PHONE_REVISION_71) {
                    negotiatedServer = negotiateSoloCapability(generation, installation, newClient, negotiatedServer) { c, s, i, current ->
                        aidenRequestRevision71Capability(capability, c, s, i, current)
                    }
                }
                // Revision 73: subagent parity opt-in capabilities, each alone.
                negotiatedServer = negotiateSoloCapability(generation, installation, newClient, negotiatedServer, ::aidenRequestAgentsWorktrees)
                negotiatedServer = negotiateSoloCapability(generation, installation, newClient, negotiatedServer, ::aidenRequestAgentsBackgroundV1)
                negotiatedServer = negotiateSoloCapability(generation, installation, newClient, negotiatedServer, ::aidenRequestAgentsControlV1)
                negotiatedServer = negotiateSoloCapability(generation, installation, newClient, negotiatedServer, ::aidenRequestAgentsQuestionsV1)
                negotiatedServer = negotiateSoloCapability(generation, installation, newClient, negotiatedServer, ::aidenRequestAgentsAcceptanceV1)
                negotiatedServer = negotiateSoloCapability(generation, installation, newClient, negotiatedServer, ::aidenRequestAgentsCustomV1)
                negotiatedServer = negotiateSoloCapability(generation, installation, newClient, negotiatedServer, ::aidenRequestAgentsUsageV1)
                negotiatedServer = negotiateSoloCapability(generation, installation, newClient, negotiatedServer, ::aidenRequestAgentsWatchdogV1)
                negotiatedServer = negotiateSoloCapability(generation, installation, newClient, negotiatedServer, ::aidenRequestAgentsWorkflowsV1)
                negotiatedServer = negotiateSoloCapability(generation, installation, newClient, negotiatedServer, ::aidenRequestAgentsWorkflowResumeV1)
                if (!isCurrent(generation, installation.id, newClient)) return@launch
                installationStore.updateServerCapabilities(
                    instanceId = installation.instanceId,
                    serverCapabilities = negotiatedServer.serverCapabilities ?: negotiatedServer.capabilities,
                    serverName = negotiatedServer.name,
                    deviceCapabilities = negotiatedServer.capabilities,
                    serverFeatures = negotiatedServer.features
                )
                // Persist the negotiated grant before publishing serverInfo;
                // progress consumers use both values as one capability gate.
                _serverInfo.value = negotiatedServer
                refreshWorkspaces(generation)
            } catch (e: AidenRemoteClientException.Server) {
                if (!isCurrent(generation, installation.id, newClient)) return@launch
                if (e.isCredentialRevoked) {
                    removeInstallation(installation.id)
                    _connectionState.value = AidenConnectionState.NEEDS_PAIRING
                } else {
                    _connectionIssue.value = AidenConnectionIssue.classify(e)
                    _connectionState.value = AidenConnectionState.OFFLINE
                }
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                if (!isCurrent(generation, installation.id, newClient)) return@launch
                _connectionIssue.value = AidenConnectionIssue.classify(e)
                _connectionState.value = AidenConnectionState.OFFLINE
            }
        }
    }

    /**
     * Existing pairings may opt into progress only after /server advertises the
     * corresponding feature. A failed or legacy negotiation leaves the pairing
     * usable with the existing chat surface.
     */
    private suspend fun negotiateProgressCapabilities(
        generation: Long,
        installation: AidenInstallation,
        client: AidenRemoteClient,
        server: AidenServer
    ): AidenServer {
        if (!isCurrent(generation, installation.id, client)) return server
        val requested = aidenProgressCapabilitiesToRequest(server, installation)
        if (requested.isEmpty()) return server
        return try {
            val completeCapabilities = client.updateDeviceCapabilities(requested)
            if (!isCurrent(generation, installation.id, client)) return server
            val refreshed = client.server().requireInstance(installation)
            if (!isCurrent(generation, installation.id, client)) return server
            // The legacy aggregate can keep Bot/chat clients working, but it
            // is not proof that the new progress grant was accepted. Require
            // the explicit server capability projection before persisting the
            // device grant used by the progress UI.
            val refreshedServerCapabilities = refreshed.serverCapabilities
            if (refreshedServerCapabilities == null || !refreshedServerCapabilities.containsAll(completeCapabilities)) {
                return refreshed
            }
            installationStore.updateServerCapabilities(
                instanceId = installation.instanceId,
                serverCapabilities = refreshedServerCapabilities,
                serverName = refreshed.name,
                deviceCapabilities = refreshed.capabilities,
                serverFeatures = refreshed.features
            )
            installationStore.updateDeviceCapabilities(installation.instanceId, completeCapabilities)
            refreshed
        } catch (error: CancellationException) {
            throw error
        } catch (error: AidenRemoteClientException.Server) {
            // Capability denial is a normal legacy/policy outcome. Only an
            // explicit revocation response should invalidate this pairing.
            if (error.statusCode == 401 ||
                error.body.code == sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorCode.CREDENTIAL_REVOKED
            ) {
                throw error
            }
            server
        } catch (error: AidenRemoteContractException.InvalidPairingExchange) {
            // `/server` answered for another desktop instance: stop, never carry on with it.
            throw error
        } catch (_: Exception) {
            server
        }
    }

    /**
     * Asks a Mac that offers one solo grant (revision 37 `bot:handoffs`, revision 39
     * `schedule:cards`, revision 45 `bot:images`) for it, alone, when this pairing doesn't hold it yet. A 400 or 404 means
     * only that the Mac can't grant it; the pairing carries on with what it has.
     */
    private suspend fun negotiateSoloCapability(
        generation: Long,
        installation: AidenInstallation,
        client: AidenRemoteClient,
        server: AidenServer,
        request: suspend (AidenRemoteClient, AidenServer, AidenInstallation, () -> Boolean) -> AidenSoloCapabilityNegotiation?
    ): AidenServer {
        val outcome = request(client, server, installation) {
            isCurrent(generation, installation.id, client)
        } ?: return server
        val refreshed = outcome.server.requireInstance(installation)
        val granted = outcome.granted ?: return refreshed
        installationStore.updateServerCapabilities(
            instanceId = installation.instanceId,
            serverCapabilities = refreshed.serverCapabilities ?: refreshed.capabilities,
            serverName = refreshed.name,
            deviceCapabilities = refreshed.capabilities,
            serverFeatures = refreshed.features
        )
        installationStore.updateDeviceCapabilities(installation.instanceId, granted)
        return refreshed
    }

    /** Re-reads the Mac's workspaces; callers that must see the result can join the returned job. */
    fun refreshWorkspaces(expectedGeneration: Long = activationGeneration): Job? {
        val currentClient = _client.value ?: return null
        val instanceId = activeInstanceId
        val installationId = installationStore.activeInstallation?.id ?: return null
        return scope.launch {
            try {
                val list = currentClient.workspaces()
                if (!isCurrent(expectedGeneration, installationId, currentClient)) return@launch
                _workspaces.value = list
                if (instanceId != null) {
                    // A hidden No workspace record can't be archived (the Chats group has no
                    // Unarchive), so a flag an older build left on one is dropped here.
                    archiveStore.prune(instanceId, AidenNoWorkspace.choices(list).map { it.id }.toSet())
                    readSnapshotCache.store(instanceId, AidenReadSnapshotKeys.WORKSPACES, list, workspaceListSerializer)
                }
                refreshIntentCatalog()
            } catch (_: Exception) {
            } finally {
                if (isCurrent(expectedGeneration, installationId, currentClient)) {
                    _hasCompletedWorkspaceRefresh.value = true
                }
            }
        }
    }

    /**
     * Removes one pairing and every installation-scoped local artifact in one place.
     * Both user-initiated removal and server credential revocation must use this path.
     */
    fun removeInstallation(id: String) {
        val installation = installationStore.installations.value.firstOrNull { it.id == id } ?: return
        val wasActive = installation.id == installationStore.activeInstallationId.value
        val knownWorkspaceIds = buildSet {
            if (wasActive) addAll(_workspaces.value.map { it.id })
            addAll(
                intentCatalogStore
                    ?.load()
                    ?.workspaces
                    ?.filter { it.instanceId == installation.instanceId }
                    ?.map { it.id }
                    .orEmpty()
            )
        }
        cancelDetachedWork { it?.instanceId != installation.instanceId }
        pairingMemos.keys.removeAll { it.first?.instanceId == installation.instanceId }
        archiveStore.purge(installation.instanceId)
        workspaceCache.purge(installation.instanceId, knownWorkspaceIds)
        scheduledCache.purge(installation.instanceId)
        usageCache.purge(installation.instanceId)
        readSnapshotCache.purge(installation.instanceId)
        botWatchJournals.purge(installation.instanceId, installation.deviceId, installation.createdAt)
        botPeerJournals.purge(installation.instanceId, installation.deviceId, installation.createdAt)
        botRoutineControlJournals.purge(installation.instanceId, installation.deviceId, installation.createdAt)
        botOpenWorkJournals.purge(installation.instanceId, installation.deviceId, installation.createdAt)
        botCache.purge(installation.instanceId, installation.deviceId)
        botSessionStore.purgeInstance(installation.instanceId)
        chatCache.purge(installation.instanceId)
        draftStore.purge(installation.instanceId)
        modelPreferenceStore.purge(installation.instanceId)
        navigationStore.purge(installation.instanceId)
        visualDocumentCache.purgeAll()
        purgeBrowserRecordings()
        installationStore.removeInstallation(id)
        if (!wasActive) refreshIntentCatalog()
    }

    /** Drops every recording saved for playback; none outlives the pairing that served it. */
    fun purgeBrowserRecordings() {
        try {
            browserRecordingDir.listFiles()?.forEach { if (it.isFile) it.delete() }
        } catch (_: Exception) {
        }
    }

    private fun refreshIntentCatalog() {
        val installations = installationStore.installations.value
        val activeInstanceId = installationStore.activeInstallationId.value
        val workspaceRecords = if (activeInstanceId == null) {
            emptyList()
        } else {
            // Shortcuts see chats without a workspace as one Chats entry, as the sidebar does.
            AidenNoWorkspace.grouped(_workspaces.value).map { workspace ->
                AidenIntentWorkspaceRecord(
                    id = workspace.id,
                    instanceId = activeInstanceId,
                    name = workspace.name
                )
            }
        }
        intentCatalogStore?.update(
            installations = installations.map { AidenIntentInstallationRecord(it.id, it.name) },
            activeInstallationId = activeInstanceId,
            workspaces = workspaceRecords,
            forInstanceId = activeInstanceId
        )
    }

    private fun cachedWorkspaces(instanceId: String): List<AidenWorkspace> =
        readSnapshotCache.load(instanceId, AidenReadSnapshotKeys.WORKSPACES, workspaceListSerializer).orEmpty()

    /**
     * A `/server` answer from another desktop instance never stands in for this pairing's, even
     * over the same pin: the connection stops, as on iOS (`AidenHostConnection.load`).
     */
    private fun AidenServer.requireInstance(installation: AidenInstallation): AidenServer {
        if (instanceId != installation.instanceId) throw AidenRemoteContractException.InvalidPairingExchange
        return this
    }

    private fun isCurrent(generation: Long, installationId: String, client: AidenRemoteClient): Boolean =
        activationGeneration == generation &&
            installationStore.activeInstallation?.id == installationId &&
            _client.value === client

    suspend fun createWorkspace(create: AidenWorkspaceCreate): AidenWorkspace {
        val currentClient = _client.value ?: throw AidenRemoteClientException.Disconnected()
        _isMutating.value = true
        return try {
            val created = currentClient.createWorkspace(create)
            // Reconcile at once with the server's answer; the refresh follows.
            if (_workspaces.value.none { it.id == created.id }) _workspaces.value = _workspaces.value + created
            refreshWorkspaces()
            created
        } finally {
            _isMutating.value = false
        }
    }

    suspend fun updateWorkspace(
        workspace: AidenWorkspace,
        name: String? = null,
        permission: AidenWorkspacePermission? = null,
        memoryEnabled: Boolean? = null
    ): AidenWorkspace {
        val currentClient = _client.value ?: throw AidenRemoteClientException.Disconnected()
        _isMutating.value = true
        return try {
            val updated = currentClient.updateWorkspace(
                id = workspace.id,
                revision = workspace.revision,
                patch = AidenWorkspacePatch(name = name, permission = permission, memoryEnabled = memoryEnabled)
            )
            _workspaces.value = _workspaces.value.map { if (it.id == updated.id) updated else it }
            refreshWorkspaces()
            updated
        } finally {
            _isMutating.value = false
        }
    }

    suspend fun removeWorkspace(workspace: AidenWorkspace) {
        val currentClient = _client.value ?: throw AidenRemoteClientException.Disconnected()
        _isMutating.value = true
        try {
            currentClient.removeWorkspace(workspace.id, workspace.revision)
            archiveStore.forget(workspace.id, activeInstanceId)
            _workspaces.value = _workspaces.value.filterNot { it.id == workspace.id }
            refreshWorkspaces()
        } finally {
            _isMutating.value = false
        }
    }

    suspend fun removeManagedWorktree(workspace: AidenWorkspace): AidenGitResult {
        val currentClient = _client.value ?: throw AidenRemoteClientException.Disconnected()
        _isMutating.value = true
        return try {
            val res = currentClient.deleteManagedGitWorktree(
                workspaceId = workspace.id,
                revision = workspace.revision,
                idempotencyKey = UUID.randomUUID()
            )
            archiveStore.forget(workspace.id, activeInstanceId)
            _workspaces.value = _workspaces.value.filterNot { it.id == workspace.id }
            refreshWorkspaces()
            res
        } finally {
            _isMutating.value = false
        }
    }

    suspend fun pairWithQRCode(payload: AidenPairingPayload, deviceName: String = "Android Device"): AidenInstallation {
        val exchange = AidenRemoteClient.pair(
            payload = payload,
            deviceName = deviceName,
            deviceType = AidenDeviceType.ANDROID_PHONE
        )
        val installation = installationStore.addInstallation(exchange, payload.trust)
        refreshClient()
        return installation
    }

    suspend fun pairWithManualCode(code: String, endpoint: String, deviceName: String = "Android Device"): AidenInstallation {
        val result = AidenRemoteClient.pair(
            manualCode = code,
            endpoint = endpoint,
            deviceName = deviceName,
            deviceType = AidenDeviceType.ANDROID_PHONE
        )
        val installation = installationStore.addInstallation(result.exchange, result.payload.trust)
        refreshClient()
        return installation
    }
}
