package sbtbiswas.AidenOnTheGo.features.remote

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxApprovalChoice
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPromptAccess
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPromptCardState
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPromptCopy
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPrompts
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxQuestionReply
import sbtbiswas.AidenOnTheGo.models.AidenApprovalDecision
import sbtbiswas.AidenOnTheGo.models.AidenChatSummary
import sbtbiswas.AidenOnTheGo.models.AidenForeignRunResolution
import sbtbiswas.AidenOnTheGo.models.AidenRemoteRunQuestion
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteRunApproval
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteRunEvent
import sbtbiswas.AidenOnTheGo.protocol.AidenCurrentRunPrompt
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import java.util.UUID

/**
 * One Inbox prompt card's address across every paired machine: entry ids and chat ids
 * repeat across hosts, so reads and answers are keyed by both.
 */
data class AidenPendingPromptKey(val instanceId: String, val chatId: String) {
    companion object {
        /** Single-host convenience for callers that only carry a chat id. */
        fun of(chatId: String): AidenPendingPromptKey = AidenPendingPromptKey("", chatId)
    }
}

/** Revision 73 (`runs:prompt-snapshot`): one direct pending prompt fetch. */
fun interface AidenPendingPromptSnapshot {
    suspend fun fetch(): AidenCurrentRunPrompt
}

/** What an answer from a prompt card did, for Live Activity/analytics parity with iOS. */
sealed interface AidenPendingPromptSettlement {
    /** `decision` is this phone's answer when the machine took it, or the winner's otherwise. */
    data class Approval(val approvalId: String, val decision: AidenApprovalDecision?) : AidenPendingPromptSettlement

    /** `landed` is false when someone else answered first. */
    data class Question(val landed: Boolean) : AidenPendingPromptSettlement
}

/**
 * Where an Inbox prompt card reads and answers, one machine at a time. The live source
 * goes through the row's own machine; tests provide their own.
 */
class AidenPendingPromptSource(
    val access: (AidenPendingPromptKey) -> AidenInboxPromptAccess = { AidenInboxPromptAccess() },
    /** The row's current run feed, used on hosts before `runs:prompt-snapshot` or after a 413. */
    val events: (AidenPendingPromptKey) -> Flow<AidenRemoteRunEvent> = { kotlinx.coroutines.flow.emptyFlow() },
    /** Revision 73: returns a direct snapshot fetch, or null on revision <= 72 hosts so SSE is used. */
    val snapshot: (AidenPendingPromptKey) -> AidenPendingPromptSnapshot? = { null },
    val respondToApproval: suspend (
        key: AidenPendingPromptKey,
        runId: String,
        approvalId: String,
        choice: AidenInboxApprovalChoice
    ) -> Unit = { _, _, _, _ -> },
    val respondToQuestion: suspend (
        key: AidenPendingPromptKey,
        runId: String,
        promptId: String,
        reply: AidenInboxQuestionReply
    ) -> Unit = { _, _, _, _ -> },
    /** The machine took an answer (or someone else's came first): its row should be read again. */
    val answered: (AidenPendingPromptKey) -> Unit = {},
    /** How an answer settled, for the row's Live Activity. */
    val settled: suspend (AidenPendingPromptKey, AidenPendingPromptSettlement) -> Unit = { _, _ -> },
    val copy: AidenInboxPromptCopy = AidenInboxPromptCopy.Empty
)

/**
 * The Inbox's prompt cards: for each Needs-you row that waits on an approval or a
 * question, the prompt itself is read from the row's run while the row is on screen,
 * and answered in place (iOS `AidenPendingPromptLoader` parity).
 *
 * Reads start when a card appears and stop when it goes; at most
 * [maxConcurrentReads] run at once and the rest wait their turn. Revision 73 hosts
 * fetch the pending prompt in one JSON call (`runs:prompt-snapshot`) with no SSE
 * stream and no settle delay; revision <= 72 hosts (or HTTP 413) fall back seamlessly
 * to `/runs/current/events`. A newer read, or an answer, retires an older one so a
 * late reply never lands over newer state. Duplicate appearances of the same row
 * version coalesce into one read.
 */
class AidenPendingPromptLoader(
    private val scope: CoroutineScope,
    private val source: AidenPendingPromptSource,
    private val readTimeoutMillis: Long = DEFAULT_READ_TIMEOUT_MILLIS,
    private val settleDelayMillis: Long = DEFAULT_SETTLE_DELAY_MILLIS,
    private val maxConcurrentReads: Int = MAX_CONCURRENT_READS
) {
    private val lock = Any()
    private val entryMap = mutableMapOf<AidenPendingPromptKey, AidenInboxPromptCardState>()
    private val failureMap = mutableMapOf<AidenPendingPromptKey, String>()
    private val keys = mutableMapOf<AidenPendingPromptKey, String>()
    private val requestedAsksApproval = mutableMapOf<AidenPendingPromptKey, Boolean>()
    private val promptVersions = mutableMapOf<AidenPendingPromptKey, String>()
    private val meta = mutableMapOf<AidenPendingPromptKey, AidenPendingPromptMeta>()
    private val reads = mutableMapOf<AidenPendingPromptKey, Job>()
    private val waiting = ArrayDeque<AidenPendingPromptKey>()
    private val tokens = mutableMapOf<AidenPendingPromptKey, UUID>()
    private val answers = mutableMapOf<AidenPendingPromptKey, Job>()
    /** A newer version of a row seen while its answer was out, read once it lands. */
    private val deferredKeys = mutableMapOf<AidenPendingPromptKey, String>()

    private val _entries = MutableStateFlow<Map<AidenPendingPromptKey, AidenInboxPromptCardState>>(emptyMap())
    val entries: StateFlow<Map<AidenPendingPromptKey, AidenInboxPromptCardState>> = _entries.asStateFlow()

    private val _failures = MutableStateFlow<Map<AidenPendingPromptKey, String>>(emptyMap())
    val failures: StateFlow<Map<AidenPendingPromptKey, String>> = _failures.asStateFlow()

    init {
        require(maxConcurrentReads > 0) { "maxConcurrentReads must be positive" }
        require(readTimeoutMillis > 0) { "readTimeoutMillis must be positive" }
        require(settleDelayMillis > 0) { "settleDelayMillis must be positive" }
    }

    fun entry(key: AidenPendingPromptKey): AidenInboxPromptCardState? = _entries.value[key]

    fun failure(key: AidenPendingPromptKey): String? = _failures.value[key]

    /** Rows answered from their card, sent or confirmed. */
    val answeredIDs: Set<AidenPendingPromptKey>
        get() = synchronized(lock) {
            entryMap.filterValues { it is AidenInboxPromptCardState.Answering || it is AidenInboxPromptCardState.Answered }.keys.toSet()
        }

    /** The rows in [answeredIDs], each with the version of the row its answer was for. */
    val answeredVersions: Map<AidenPendingPromptKey, String>
        get() = synchronized(lock) {
            entryMap.mapNotNull { (key, entry) ->
                if (entry is AidenInboxPromptCardState.Answering || entry is AidenInboxPromptCardState.Answered) {
                    promptVersions[key]?.let { key to it }
                } else null
            }.toMap()
        }

    /** Whether this phone may read runs on [key]'s machine right now. */
    fun canRead(key: AidenPendingPromptKey): Boolean = source.access(key).canObserve

    /** Whether a card shows for [key] at all: not on a machine this phone can't read runs on. */
    fun showsCard(key: AidenPendingPromptKey): Boolean = when (val entry = _entries.value[key]) {
        is AidenInboxPromptCardState.Unavailable -> false
        null -> source.access(key).canObserve
        else -> true
    }

    /**
     * A card came on screen for [key] at row version [version]. The same version
     * appearing again coalesces; a new version retires the read in flight.
     */
    fun appear(key: AidenPendingPromptKey, version: String, asksApproval: Boolean) {
        synchronized(lock) {
            requestedAsksApproval[key] = asksApproval
            if (answers.containsKey(key)) {
                if (keys[key] != version) deferredKeys[key] = version
                return
            }
            val current = entryMap[key]
            if (keys[key] == version && current != null && current !is AidenInboxPromptCardState.Loading) return
            if (keys[key] == version && (reads.containsKey(key) || waiting.contains(key))) return
            keys[key] = version
            cancelReadLocked(key)
            if (current == null || current is AidenInboxPromptCardState.Unavailable || current is AidenInboxPromptCardState.Loading) {
                // A prompt or an answer already on the card stays while it reads again.
                entryMap[key] = AidenInboxPromptCardState.Loading(asksApproval)
                publishLocked()
            }
            if (!waiting.contains(key)) waiting.addLast(key)
        }
        startWaitingReads()
    }

    fun appear(instanceId: String, chatId: String, version: String, asksApproval: Boolean) {
        appear(AidenPendingPromptKey(instanceId, chatId), version, asksApproval)
    }

    /** The card went off screen: its read stops. A prompt already read stays. */
    fun disappear(key: AidenPendingPromptKey) {
        val toCancel = mutableListOf<Job>()
        synchronized(lock) {
            forgetReadLocked(key, toCancel)
        }
        toCancel.forEach { it.cancel() }
        startWaitingReads()
    }

    /** Rows that left the list take their cards with them. */
    fun retain(ids: Set<AidenPendingPromptKey>) {
        val toCancel = mutableListOf<Job>()
        synchronized(lock) {
            val stale = buildSet {
                addAll(entryMap.keys)
                addAll(keys.keys)
                addAll(reads.keys)
                addAll(waiting)
                addAll(failureMap.keys)
                addAll(promptVersions.keys)
                addAll(deferredKeys.keys)
                addAll(meta.keys)
                addAll(requestedAsksApproval.keys)
                addAll(answers.keys)
            }.filterNot { it in ids }
            for (key in stale) {
                reads.remove(key)?.let { toCancel += it }
                waiting.removeAll { it == key }
                tokens.remove(key)
                answers.remove(key)
                entryMap.remove(key)
                keys.remove(key)
                failureMap.remove(key)
                promptVersions.remove(key)
                deferredKeys.remove(key)
                requestedAsksApproval.remove(key)
                meta.remove(key)
            }
            publishLocked()
        }
        toCancel.forEach { it.cancel() }
        startWaitingReads()
    }

    /** The list went away: every read stops. Answers already sent finish. */
    fun stopReading() {
        val toCancel = mutableListOf<Job>()
        synchronized(lock) {
            val active = buildSet {
                addAll(reads.keys)
                addAll(waiting)
            }
            for (key in active) forgetReadLocked(key, toCancel)
        }
        toCancel.forEach { it.cancel() }
    }

    /** Sends an approval answer. The card reads as answered at once and rolls back if refused. */
    fun answer(key: AidenPendingPromptKey, choice: AidenInboxApprovalChoice) {
        var job: Job? = null
        synchronized(lock) {
            if (answers.containsKey(key)) return
            val card = entryMap[key] as? AidenInboxPromptCardState.Approval ?: return
            val prompt = meta[key] ?: return
            val approvalId = prompt.approvalId ?: return
            if (choice !in card.inlineChoices && choice !in card.moreAllows) return
            val keyVersion = keys[key]
            if (keyVersion != null && (reads.containsKey(key) || waiting.contains(key))) {
                deferredKeys.putIfAbsent(key, keyVersion)
                keys.remove(key)
            }
            cancelReadLocked(key)
            failureMap.remove(key)
            entryMap[key] = AidenInboxPromptCardState.Answering(choice.answered, asksApproval = true)
            publishLocked()
            val next = scope.launch(start = CoroutineStart.LAZY) {
                val error = try {
                    source.respondToApproval(key, prompt.runId, approvalId, choice)
                    null
                } catch (e: CancellationException) {
                    if (!isActive) throw e
                    e
                } catch (e: Exception) {
                    e
                }
                completeAnswer(key, card, choice, approvalId, error)
            }
            answers[key] = next
            job = next
        }
        job?.start()
        startWaitingReads()
    }

    /** Sends a quick reply to a question, as [answer] does. */
    fun reply(key: AidenPendingPromptKey, reply: AidenInboxQuestionReply) {
        var job: Job? = null
        synchronized(lock) {
            if (answers.containsKey(key)) return
            val card = entryMap[key] as? AidenInboxPromptCardState.Question ?: return
            val prompt = meta[key] ?: return
            val promptId = prompt.promptId ?: return
            if (card.replies.none { it == reply }) return
            val keyVersion = keys[key]
            if (keyVersion != null && (reads.containsKey(key) || waiting.contains(key))) {
                deferredKeys.putIfAbsent(key, keyVersion)
                keys.remove(key)
            }
            cancelReadLocked(key)
            failureMap.remove(key)
            val line = source.copy.answeredReply(reply.text)
            entryMap[key] = AidenInboxPromptCardState.Answering(line, asksApproval = false)
            publishLocked()
            val next = scope.launch(start = CoroutineStart.LAZY) {
                val error = try {
                    source.respondToQuestion(key, prompt.runId, promptId, reply)
                    null
                } catch (e: CancellationException) {
                    if (!isActive) throw e
                    e
                } catch (e: Exception) {
                    e
                }
                completeReply(key, card, line, error)
            }
            answers[key] = next
            job = next
        }
        job?.start()
        startWaitingReads()
    }

    private suspend fun completeAnswer(
        key: AidenPendingPromptKey,
        loadedCard: AidenInboxPromptCardState.Approval,
        choice: AidenInboxApprovalChoice,
        approvalId: String,
        error: Exception?
    ) {
        var notifyAnswered = false
        var settlement: AidenPendingPromptSettlement? = null
        synchronized(lock) {
            answers.remove(key)
            if (entryMap[key] is AidenInboxPromptCardState.Answering) {
                if (error == null) {
                    entryMap[key] = AidenInboxPromptCardState.Answered(choice.answered, asksApproval = true)
                    notifyAnswered = true
                    settlement = AidenPendingPromptSettlement.Approval(approvalId, choice.decision)
                } else {
                    val loser = AidenForeignRunResolution.loser(error)
                    if (loser != null) {
                        entryMap[key] = AidenInboxPromptCardState.Answered(loser.notice, asksApproval = true)
                        notifyAnswered = true
                        val winner = (loser.prompt as? AidenForeignRunResolution.Prompt.Approval)?.decision
                        settlement = AidenPendingPromptSettlement.Approval(approvalId, winner)
                    } else {
                        val message = source.copy.answerFailed.ifEmpty { error.message ?: "" }
                        entryMap[key] = loadedCard.copy(failure = message)
                        if (!aidenPendingPromptCancellation(error)) failureMap[key] = message
                    }
                }
                publishLocked()
            }
        }
        if (notifyAnswered) {
            source.answered(key)
            settlement?.let { source.settled(key, it) }
        }
        readDeferred(key)
        startWaitingReads()
    }

    private suspend fun completeReply(
        key: AidenPendingPromptKey,
        loadedCard: AidenInboxPromptCardState.Question,
        line: String,
        error: Exception?
    ) {
        var notifyAnswered = false
        var settlement: AidenPendingPromptSettlement? = null
        synchronized(lock) {
            answers.remove(key)
            if (entryMap[key] is AidenInboxPromptCardState.Answering) {
                if (error == null) {
                    entryMap[key] = AidenInboxPromptCardState.Answered(line, asksApproval = false)
                    notifyAnswered = true
                    settlement = AidenPendingPromptSettlement.Question(landed = true)
                } else {
                    val loser = AidenForeignRunResolution.loser(error)
                    if (loser != null) {
                        entryMap[key] = AidenInboxPromptCardState.Answered(loser.notice, asksApproval = false)
                        notifyAnswered = true
                        settlement = AidenPendingPromptSettlement.Question(landed = false)
                    } else {
                        val message = source.copy.replyFailed.ifEmpty { error.message ?: "" }
                        entryMap[key] = loadedCard.copy(failure = message)
                        if (!aidenPendingPromptCancellation(error)) failureMap[key] = message
                    }
                }
                publishLocked()
            }
        }
        if (notifyAnswered) {
            source.answered(key)
            settlement?.let { source.settled(key, it) }
        }
        readDeferred(key)
        startWaitingReads()
    }

    private fun readDeferred(key: AidenPendingPromptKey) {
        val version = synchronized(lock) { deferredKeys.remove(key) } ?: return
        appear(key, version, asksApprovalOf(key))
    }

    private fun startWaitingReads() {
        while (true) {
            val next = synchronized(lock) {
                if (reads.size >= maxConcurrentReads || waiting.isEmpty()) return
                waiting.removeFirst()
            }
            startRead(next)
        }
    }

    private fun startRead(key: AidenPendingPromptKey) {
        val access = source.access(key)
        val token = UUID.randomUUID()
        val version: String?
        synchronized(lock) {
            tokens[key] = token
            version = keys[key]
        }
        if (!access.canObserve) {
            // The machine is out of reach for now, not empty: the row shows plain,
            // and reads again when it comes back or shows again.
            synchronized(lock) {
                if (tokens.remove(key) == token) {
                    keys.remove(key)
                    if (entryMap[key] is AidenInboxPromptCardState.Loading) {
                        entryMap.remove(key)
                        publishLocked()
                    }
                }
            }
            return
        }
        val snapshotFetch = try {
            source.snapshot(key)
        } catch (_: Exception) {
            synchronized(lock) {
                if (tokens[key] == token) keys.remove(key)
            }
            settle(key, token, null, AidenInboxPromptCardState.Unavailable(asksApprovalOf(key)))
            return
        }
        if (snapshotFetch != null) {
            launchSnapshotRead(key, token, version, access, snapshotFetch)
        } else {
            launchStreamRead(key, token, version, access)
        }
    }

    private fun launchSnapshotRead(
        key: AidenPendingPromptKey,
        token: UUID,
        version: String?,
        access: AidenInboxPromptAccess,
        fetch: AidenPendingPromptSnapshot
    ) {
        var job: Job? = null
        synchronized(lock) {
            if (tokens[key] != token) return
            val next = scope.launch(start = CoroutineStart.LAZY) {
                val outcome = try {
                    openPromptFromSnapshot(fetch, access, source.copy, readTimeoutMillis)
                } catch (e: CancellationException) {
                    throw e
                }
                if (!isActive) return@launch
                when (outcome) {
                    is AidenPromptReadOutcome.Prompt -> {
                        val prompt = outcome.prompt
                        if (prompt == null) {
                            settle(key, token, version, AidenInboxPromptCardState.Unavailable(asksApprovalOf(key)))
                        } else {
                            settle(key, token, version, prompt.card, prompt.meta)
                        }
                    }
                    AidenPromptReadOutcome.FallbackToStream -> launchStreamRead(key, token, version, access)
                    AidenPromptReadOutcome.Nothing, AidenPromptReadOutcome.Cancelled ->
                        settle(key, token, version, AidenInboxPromptCardState.Unavailable(asksApprovalOf(key)))
                }
            }
            reads[key] = next
            job = next
        }
        job?.start()
    }

    private fun launchStreamRead(
        key: AidenPendingPromptKey,
        token: UUID,
        version: String?,
        access: AidenInboxPromptAccess
    ) {
        val flow = try {
            source.events(key)
        } catch (_: Exception) {
            synchronized(lock) {
                if (tokens[key] == token) keys.remove(key)
            }
            settle(key, token, null, AidenInboxPromptCardState.Unavailable(asksApprovalOf(key)))
            return
        }
        var job: Job? = null
        synchronized(lock) {
            if (tokens[key] != token) return
            val next = scope.launch(start = CoroutineStart.LAZY) {
                val outcome = try {
                    openPromptFromStream(flow, access, source.copy, readTimeoutMillis, settleDelayMillis)
                } catch (e: CancellationException) {
                    throw e
                }
                if (!isActive) return@launch
                when (outcome) {
                    is AidenPromptReadOutcome.Prompt -> {
                        val prompt = outcome.prompt
                        if (prompt == null) {
                            settle(key, token, version, AidenInboxPromptCardState.Unavailable(asksApprovalOf(key)))
                        } else {
                            settle(key, token, version, prompt.card, prompt.meta)
                        }
                    }
                    AidenPromptReadOutcome.Nothing,
                    AidenPromptReadOutcome.Cancelled,
                    AidenPromptReadOutcome.FallbackToStream ->
                        settle(key, token, version, AidenInboxPromptCardState.Unavailable(asksApprovalOf(key)))
                }
            }
            reads[key] = next
            job = next
        }
        job?.start()
    }

    /** `version` is the row's version the read was for. */
    private fun settle(
        key: AidenPendingPromptKey,
        token: UUID,
        version: String?,
        entry: AidenInboxPromptCardState,
        promptMeta: AidenPendingPromptMeta? = null
    ) {
        synchronized(lock) {
            if (tokens[key] != token) return
            tokens.remove(key)
            reads.remove(key)
            val current = entryMap[key]
            if (entry is AidenInboxPromptCardState.Unavailable && current is AidenInboxPromptCardState.Answered) {
                // A card this phone answered keeps saying so when the run has nothing left open,
                // now for this version too; the row leaves once its machine's list says so.
                if (version != null) promptVersions[key] = version
            } else {
                if (entry is AidenInboxPromptCardState.Approval || entry is AidenInboxPromptCardState.Question) {
                    if (version != null) promptVersions[key] = version
                    if (promptMeta != null) meta[key] = promptMeta
                } else if (entry is AidenInboxPromptCardState.Unavailable) {
                    meta.remove(key)
                }
                entryMap[key] = entry
                publishLocked()
            }
        }
        startWaitingReads()
    }

    private fun asksApprovalOf(key: AidenPendingPromptKey): Boolean = synchronized(lock) {
        requestedAsksApproval[key] ?: entryMap[key]?.asksApproval ?: false
    }

    private fun cancelReadLocked(key: AidenPendingPromptKey) {
        reads.remove(key)?.cancel()
        waiting.removeAll { it == key }
        tokens.remove(key)
    }

    private fun forgetReadLocked(key: AidenPendingPromptKey, toCancel: MutableList<Job>) {
        if (!reads.containsKey(key) && !waiting.contains(key)) return
        reads.remove(key)?.let { toCancel += it }
        waiting.removeAll { it == key }
        tokens.remove(key)
        keys.remove(key)
        if (entryMap[key] is AidenInboxPromptCardState.Loading) {
            entryMap.remove(key)
            publishLocked()
        }
    }

    private fun publishLocked() {
        _entries.value = entryMap.toMap()
        _failures.value = failureMap.toMap()
    }

    companion object {
        const val MAX_CONCURRENT_READS = 3
        const val DEFAULT_READ_TIMEOUT_MILLIS = 8_000L
        const val DEFAULT_SETTLE_DELAY_MILLIS = 250L

        /** The row version a card was read for: a new turn, prompt or state reads it again. */
        fun version(summary: AidenChatSummary): String =
            "${summary.revision}|${summary.displayRowState.wire}|${summary.updatedAt}"

        private suspend fun openPromptFromSnapshot(
            fetch: AidenPendingPromptSnapshot,
            access: AidenInboxPromptAccess,
            copy: AidenInboxPromptCopy,
            timeoutMillis: Long
        ): AidenPromptReadOutcome = coroutineScope {
            val result = CompletableDeferred<AidenPromptReadOutcome>()
            val fetchJob = launch {
                try {
                    val snapshot = fetch.fetch()
                    if (!isActive) return@launch
                    val prompt = aidenPendingLoadedPrompt(snapshot, access, copy)
                    if (!result.isCompleted) result.complete(AidenPromptReadOutcome.Prompt(prompt))
                } catch (e: CancellationException) {
                    if (!result.isCompleted) result.complete(AidenPromptReadOutcome.Cancelled)
                    if (!isActive) throw e
                } catch (e: Exception) {
                    if (!result.isCompleted) {
                        result.complete(
                            if (aidenPendingPromptPayloadTooLarge(e)) AidenPromptReadOutcome.FallbackToStream
                            else AidenPromptReadOutcome.Nothing
                        )
                    }
                }
            }
            val timeoutJob = launch {
                delay(timeoutMillis)
                if (!result.isCompleted) result.complete(AidenPromptReadOutcome.Nothing)
            }
            val outcome = result.await()
            fetchJob.cancel()
            timeoutJob.cancel()
            outcome
        }

        private suspend fun openPromptFromStream(
            stream: Flow<AidenRemoteRunEvent>,
            access: AidenInboxPromptAccess,
            copy: AidenInboxPromptCopy,
            timeoutMillis: Long,
            settleDelayMillis: Long
        ): AidenPromptReadOutcome = coroutineScope {
            val heard = AidenOpenRunPromptsHeard()
            val result = CompletableDeferred<AidenPromptReadOutcome>()
            val eventsJob = launch {
                try {
                    stream.collect { event ->
                        if (heard.apply(event)) {
                            if (!result.isCompleted) result.complete(AidenPromptReadOutcome.Prompt(null))
                            throw AidenPromptStreamEnded()
                        }
                    }
                    if (!result.isCompleted) result.complete(heard.outcome(access, copy))
                } catch (_: AidenPromptStreamEnded) {
                    // The run ended: nothing is still open.
                } catch (e: CancellationException) {
                    if (!result.isCompleted) result.complete(AidenPromptReadOutcome.Cancelled)
                    if (!isActive) throw e
                } catch (e: Exception) {
                    if (!result.isCompleted) {
                        result.complete(
                            if (aidenPendingPromptCancellation(e)) AidenPromptReadOutcome.Cancelled
                            else AidenPromptReadOutcome.Nothing
                        )
                    }
                }
            }
            val settleJob = launch {
                var last = 0
                while (true) {
                    delay(settleDelayMillis)
                    val count = heard.count()
                    if (count > 0 && count == last) {
                        if (!result.isCompleted) result.complete(heard.outcome(access, copy))
                        break
                    }
                    last = count
                }
            }
            val timeoutJob = launch {
                delay(timeoutMillis)
                if (!result.isCompleted) result.complete(heard.outcome(access, copy))
            }
            val outcome = result.await()
            eventsJob.cancel()
            settleJob.cancel()
            timeoutJob.cancel()
            outcome
        }

        private fun aidenPendingPromptPayloadTooLarge(error: Throwable): Boolean = when (error) {
            is AidenRemoteClientException.Server -> error.statusCode == 413
            is AidenRemoteClientException.UnexpectedStatus -> error.statusCode == 413
            else -> false
        }

        private fun aidenPendingPromptCancellation(error: Throwable?): Boolean {
            var current = error
            while (current != null) {
                if (current is CancellationException) return true
                current = current.cause
            }
            return false
        }
    }
}

/** What a run has said so far: how many events, and which prompts are still open after resolutions. */
private class AidenOpenRunPromptsHeard {
    private var countValue = 0
    private var runId: String? = null
    private val approvals = mutableListOf<AidenRemoteRunApproval>()
    private val questions = mutableListOf<AidenRemoteRunQuestion>()

    @Synchronized
    fun count(): Int = countValue

    /** Takes one event; true once the run ended, so nothing is open. */
    @Synchronized
    fun apply(event: AidenRemoteRunEvent): Boolean {
        countValue += 1
        if (runId != event.runId) {
            runId = event.runId
            approvals.clear()
            questions.clear()
        }
        when (val kind = event.kind) {
            is AidenRemoteRunEvent.Kind.Started, is AidenRemoteRunEvent.Kind.Content -> Unit
            is AidenRemoteRunEvent.Kind.Snapshot -> {
                val snapshot = kind.snapshot
                runId = snapshot.runId
                approvals.clear()
                approvals.addAll(snapshot.approvals)
                questions.clear()
                questions.addAll(snapshot.questions)
            }
            is AidenRemoteRunEvent.Kind.ApprovalRequired -> {
                approvals.removeAll { it.approvalId == kind.approval.approvalId }
                approvals.add(kind.approval)
            }
            is AidenRemoteRunEvent.Kind.ApprovalResolved -> approvals.removeAll { it.approvalId == kind.approvalId }
            is AidenRemoteRunEvent.Kind.QuestionRequired -> {
                questions.removeAll { it.promptId == kind.question.promptId }
                questions.add(kind.question)
            }
            is AidenRemoteRunEvent.Kind.QuestionResolved -> questions.removeAll { it.promptId == kind.promptId }
            is AidenRemoteRunEvent.Kind.Ended -> {
                approvals.clear()
                questions.clear()
                return true
            }
        }
        return false
    }

    /** The open prompt once the run said something; nothing to show otherwise. */
    @Synchronized
    fun outcome(
        access: AidenInboxPromptAccess,
        copy: AidenInboxPromptCopy
    ): AidenPromptReadOutcome {
        val run = runId
        if (countValue == 0 || run == null) return AidenPromptReadOutcome.Nothing
        return AidenPromptReadOutcome.Prompt(
            aidenPendingLoadedPrompt(run, approvals.toList(), questions.toList(), access, copy)
        )
    }
}

private data class AidenPendingPromptMeta(val runId: String, val approvalId: String?, val promptId: String?)

private data class AidenPendingLoadedPrompt(
    val card: AidenInboxPromptCardState,
    val meta: AidenPendingPromptMeta
)

private sealed interface AidenPromptReadOutcome {
    data class Prompt(val prompt: AidenPendingLoadedPrompt?) : AidenPromptReadOutcome
    data object Nothing : AidenPromptReadOutcome
    data object FallbackToStream : AidenPromptReadOutcome
    data object Cancelled : AidenPromptReadOutcome
}

private fun aidenPendingLoadedPrompt(
    snapshot: AidenCurrentRunPrompt,
    access: AidenInboxPromptAccess,
    copy: AidenInboxPromptCopy
): AidenPendingLoadedPrompt? {
    val runId = snapshot.runId ?: return null
    return aidenPendingLoadedPrompt(runId, snapshot.approvals, snapshot.questions, access, copy)
}

private fun aidenPendingLoadedPrompt(
    runId: String,
    approvals: List<AidenRemoteRunApproval>,
    questions: List<AidenRemoteRunQuestion>,
    access: AidenInboxPromptAccess,
    copy: AidenInboxPromptCopy
): AidenPendingLoadedPrompt? {
    approvals.firstOrNull()?.let { approval ->
        return AidenPendingLoadedPrompt(
            card = AidenInboxPrompts.approval(approval, access, copy),
            meta = AidenPendingPromptMeta(runId, approval.approvalId, null)
        )
    }
    questions.firstOrNull()?.let { question ->
        return AidenPendingLoadedPrompt(
            card = AidenInboxPrompts.question(question, access.canRespondToQuestions, copy),
            meta = AidenPendingPromptMeta(runId, null, question.promptId)
        )
    }
    return null
}

private class AidenPromptStreamEnded : Exception()
