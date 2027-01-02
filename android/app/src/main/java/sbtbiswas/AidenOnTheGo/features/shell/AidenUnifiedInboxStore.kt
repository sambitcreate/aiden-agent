package sbtbiswas.AidenOnTheGo.features.shell

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.features.remote.AidenPendingPromptKey
import sbtbiswas.AidenOnTheGo.features.remote.AidenPendingPromptLoader
import sbtbiswas.AidenOnTheGo.features.remote.AidenPendingPromptSettlement
import sbtbiswas.AidenOnTheGo.features.remote.AidenPendingPromptSnapshot
import sbtbiswas.AidenOnTheGo.features.remote.AidenPendingPromptSource
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxApprovalChoice
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxNotice
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPromptAccess
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPromptCardState
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPromptCopy
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxQuestionReply
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenInboxPromptAccess
import sbtbiswas.AidenOnTheGo.models.AidenApprovalDecision
import sbtbiswas.AidenOnTheGo.models.AidenApprovalScope
import sbtbiswas.AidenOnTheGo.models.AidenCatchUpEnding
import sbtbiswas.AidenOnTheGo.models.AidenCatchUpQueue
import sbtbiswas.AidenOnTheGo.models.AidenChatRowState
import sbtbiswas.AidenOnTheGo.models.AidenChatSummary
import sbtbiswas.AidenOnTheGo.models.AidenChatTriageChange
import sbtbiswas.AidenOnTheGo.models.AidenInbox
import sbtbiswas.AidenOnTheGo.models.AidenInboxSegment
import sbtbiswas.AidenOnTheGo.models.AidenQuestionAnswer
import sbtbiswas.AidenOnTheGo.models.AidenQuestionRespondRequest
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInbox
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxEntry
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxHostInput
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxSection
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxSnapshot
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import java.time.Duration
import java.time.Instant
import java.util.UUID

/** Transient Undo/status notice emitted after an Inbox triage action. */
data class AidenUnifiedInboxNotice(
    val instanceId: String,
    val deviceId: String,
    val chatId: String,
    val notice: AidenInboxNotice,
    val beforeSummary: AidenChatSummary? = null,
    val id: UUID = notice.id
)

/** Everything the Unified Inbox screen draws, derived from all connected hosts. */
data class AidenUnifiedInboxState(
    val segment: AidenInboxSegment = AidenInboxSegment.NEEDS_YOU,
    /** Rows of the selected segment, in display order. */
    val entries: List<AidenUnifiedInboxEntry> = emptyList(),
    /** Rows of the selected segment grouped under their section headings. */
    val sections: List<AidenUnifiedInboxSection> = emptyList(),
    /** Unique rows needing the person on online hosts, less prompts answered here. */
    val needsYouCount: Int = 0,
    val runningCount: Int = 0,
    val needsYou: List<AidenUnifiedInboxEntry> = emptyList(),
    val running: List<AidenUnifiedInboxEntry> = emptyList(),
    val recent: List<AidenUnifiedInboxEntry> = emptyList(),
    val done: List<AidenUnifiedInboxEntry> = emptyList(),
    val machineCount: Int = 0,
    val showsMachineBadges: Boolean = false,
    val selectedMachineId: String? = null,
    val catchUpQueue: AidenCatchUpQueue? = null,
    val catchUpCurrent: AidenUnifiedInboxEntry? = null,
    val catchUpRemainingCount: Int = 0,
    val catchUpEnding: AidenCatchUpEnding? = null,
    val promptEntries: Map<AidenPendingPromptKey, AidenInboxPromptCardState> = emptyMap(),
    val promptFailures: Map<AidenPendingPromptKey, String> = emptyMap(),
    val answeredPromptKeys: Set<AidenPendingPromptKey> = emptySet(),
    val hosts: List<AidenUnifiedInboxHostInput> = emptyList(),
    val isLoading: Boolean = false,
    val notice: AidenUnifiedInboxNotice? = null
) {
    /** Whether the prominent Catch Up entry has rows waiting on the person. */
    val showsCatchUp: Boolean get() = needsYouCount > 0

    fun promptKey(entry: AidenUnifiedInboxEntry): AidenPendingPromptKey? =
        if (entry.isBot || entry.chatSummary == null) null else AidenPendingPromptKey(entry.instanceId, entry.chatSummary.id)

    /** Whether this Needs-you chat row shows a prompt card instead of its plain row. */
    fun showsPromptCard(entry: AidenUnifiedInboxEntry): Boolean {
        if (!entry.isOnline || entry.isBot) return false
        val chat = entry.chatSummary ?: return false
        if (chat.displayRowState != AidenChatRowState.NEEDS_APPROVAL &&
            chat.displayRowState != AidenChatRowState.NEEDS_INPUT
        ) return false
        val key = promptKey(entry) ?: return false
        val prompt = promptEntries[key] ?: return false
        return prompt !is AidenInboxPromptCardState.Unavailable
    }

    fun promptFor(entry: AidenUnifiedInboxEntry): AidenInboxPromptCardState? {
        if (!showsPromptCard(entry)) return null
        val key = promptKey(entry) ?: return null
        return promptEntries[key]
    }

    fun promptFailureFor(entry: AidenUnifiedInboxEntry): String? {
        val key = promptKey(entry) ?: return null
        return promptFailures[key]
    }
}

/**
 * The Unified Inbox across every paired computer: merges each host's chats and
 * Bots into one set of sections, filters them by segment, runs Catch Up across
 * Needs-you rows, and loads/answers inline approval and question cards through
 * one [AidenPendingPromptLoader] keyed by host and chat.
 */
class AidenUnifiedInboxStore(
    private val scope: CoroutineScope,
    private val inboxPromptCopy: AidenInboxPromptCopy = AidenInboxPromptCopy.Empty,
    promptSource: AidenPendingPromptSource? = null,
    private val now: () -> Instant = { Instant.now() },
    readTimeoutMillis: Long = AidenPendingPromptLoader.DEFAULT_READ_TIMEOUT_MILLIS,
    settleDelayMillis: Long = AidenPendingPromptLoader.DEFAULT_SETTLE_DELAY_MILLIS,
    private val onPromptAnswered: (AidenPendingPromptKey) -> Unit = {},
    private val onPromptSettled: suspend (AidenPendingPromptKey, AidenPendingPromptSettlement) -> Unit = { _, _ -> }
) {
    private val _hosts = MutableStateFlow<List<AidenUnifiedInboxHostInput>>(emptyList())
    /** The last host inputs handed to the store. */
    val hosts: StateFlow<List<AidenUnifiedInboxHostInput>> = _hosts.asStateFlow()

    private var selectedSegment: AidenInboxSegment = AidenInboxSegment.NEEDS_YOU
    private var selectedMachineId: String? = null
    private var catchUpQueue: AidenCatchUpQueue? = null
    private var catchUpEnding: AidenCatchUpEnding? = null
    private var isLoading: Boolean = false
    private var activeNotice: AidenUnifiedInboxNotice? = null
    private val pendingMutations = LinkedHashMap<PendingChatKey, PendingChatMutations>()

    private val _state = MutableStateFlow(AidenUnifiedInboxState())
    val state: StateFlow<AidenUnifiedInboxState> = _state.asStateFlow()

    private val promptLoader = AidenPendingPromptLoader(
        scope = scope,
        source = promptSource ?: livePromptSource(),
        readTimeoutMillis = readTimeoutMillis,
        settleDelayMillis = settleDelayMillis
    )

    init {
        scope.launch {
            combine(promptLoader.entries, promptLoader.failures) { _, _ -> Unit }
                .collect { publishState() }
        }
    }

    // MARK: Hosts and segments

    @Synchronized
    fun setHosts(hosts: List<AidenUnifiedInboxHostInput>) {
        _hosts.value = reconcilePendingMutations(hosts, now())
        if (hosts.isNotEmpty()) isLoading = false
        settleCatchUpHost()
        syncPrompts()
        publishState()
    }

    @Synchronized
    fun setLoading(loading: Boolean) {
        if (isLoading == loading) return
        isLoading = loading
        publishState()
    }

    @Synchronized
    fun updateHost(host: AidenUnifiedInboxHostInput) {
        val current = _hosts.value
        val index = current.indexOfFirst { it.instanceId == host.instanceId }
        setHosts(
            if (index >= 0) current.toMutableList().also { it[index] = host } else current + host
        )
    }

    @Synchronized
    fun removeHost(instanceId: String) {
        setHosts(_hosts.value.filterNot { it.instanceId == instanceId })
    }

    @Synchronized
    fun selectSegment(segment: AidenInboxSegment) {
        selectedSegment = segment
        publishState()
    }

    fun setSegment(segment: AidenInboxSegment) = selectSegment(segment)

    @Synchronized
    fun selectMachine(instanceId: String?) {
        selectedMachineId = instanceId
        publishState()
    }

    /** Re-reads prompt cards after a host grant or connection changed without new rows. */
    @Synchronized
    fun refreshPrompts() {
        syncPrompts()
        publishState()
    }

    fun stopReading() {
        promptLoader.stopReading()
    }

    // MARK: Optimistic triage, read state, delete & undo

    /** Optimistically marks [entry] read on its host snapshot. Returns true when changed. */
    @Synchronized
    fun markRead(entry: AidenUnifiedInboxEntry): Boolean {
        if (entry.isBot || !entry.offer.markRead) return false
        val at = now()
        val updated = updateHostChat(entry.instanceId, entry.deviceId, entry.id) { before ->
            before.copy(unread = false).withoutHostPlacement()
        } ?: return false
        val before = updated.first
        if (!before.unread) return false
        val key = PendingChatKey(entry.instanceId, entry.deviceId, entry.id)
        val existing = pendingMutations[key]
        pendingMutations[key] = (existing ?: PendingChatMutations()).copy(
            markRead = PendingMarkRead(
                expiresAt = at.plus(DEFAULT_PENDING_MUTATION_TTL),
                baseRevision = before.revision,
                baseLastAssistantAt = before.lastAssistantAt,
                baseLastAssistantMessageId = before.lastAssistantMessageId
            )
        )
        syncPrompts()
        publishState()
        return true
    }

    /** Optimistically toggles Done / Not done on [entry] and posts a transient Undo notice. */
    @Synchronized
    fun toggleDone(entry: AidenUnifiedInboxEntry): AidenUnifiedInboxNotice? {
        if (entry.isBot || (!entry.offer.done && !entry.offer.undone)) return null
        val change = AidenChatTriageChange(done = !entry.offer.undone)
        return applyLocalTriage(entry, change)
    }

    /** Optimistically snoozes [entry] until [until] and posts a transient Undo notice. */
    @Synchronized
    fun snooze(entry: AidenUnifiedInboxEntry, until: Instant): AidenUnifiedInboxNotice? {
        if (entry.isBot || !entry.offer.snooze) return null
        val change = AidenChatTriageChange(snooze = AidenChatTriageChange.Snooze.Until(until))
        return applyLocalTriage(entry, change)
    }

    /** Optimistically wakes a snoozed [entry] and posts a transient Undo notice. */
    @Synchronized
    fun wake(entry: AidenUnifiedInboxEntry): AidenUnifiedInboxNotice? {
        if (entry.isBot || !entry.offer.wake) return null
        val change = AidenChatTriageChange(snooze = AidenChatTriageChange.Snooze.Wake)
        return applyLocalTriage(entry, change)
    }

    /** Optimistically removes an online chat row from its host snapshot. */
    @Synchronized
    fun deleteChat(entry: AidenUnifiedInboxEntry): Boolean {
        if (entry.isBot || !entry.isOnline) return false
        val currentHosts = _hosts.value
        val hostIndex = currentHosts.indexOfFirst {
            it.instanceId == entry.instanceId && it.deviceId == entry.deviceId
        }
        if (hostIndex < 0) return false
        val host = currentHosts[hostIndex]
        val deletedChat = host.chats.firstOrNull { it.id == entry.id } ?: return false
        val remainingChats = host.chats.filterNot { it.id == entry.id }
        val nextHosts = currentHosts.toMutableList()
        nextHosts[hostIndex] = host.copy(chats = remainingChats)
        _hosts.value = nextHosts
        val key = PendingChatKey(entry.instanceId, entry.deviceId, entry.id)
        pendingMutations[key] = PendingChatMutations(
            deleted = PendingDelete(
                expiresAt = now().plus(DEFAULT_PENDING_MUTATION_TTL),
                baseRevision = deletedChat.revision
            )
        )
        if (activeNotice?.instanceId == entry.instanceId &&
            activeNotice?.deviceId == entry.deviceId &&
            activeNotice?.chatId == entry.id
        ) {
            activeNotice = null
        }
        settleCatchUpHost()
        syncPrompts()
        publishState()
        return true
    }

    /** Reverses the optimistic triage change described by [target] (defaults to the active notice). */
    @Synchronized
    fun undoNotice(target: AidenUnifiedInboxNotice? = activeNotice): Boolean {
        val current = target ?: return false
        val changed = current.notice as? AidenInboxNotice.Changed ?: return false
        val undoChange = changed.undo ?: return false
        val at = now()
        val restored = updateHostChat(current.instanceId, current.deviceId, current.chatId) { latest ->
            current.beforeSummary ?: AidenInbox.applyingOptimisticTriage(
                change = undoChange,
                summary = latest,
                now = at,
                alsoMarkRead = false
            )
        }
        if (activeNotice?.id == current.id) {
            activeNotice = null
        }
        if (restored != null) {
            val latest = restored.first
            val key = PendingChatKey(current.instanceId, current.deviceId, current.chatId)
            val existing = pendingMutations[key]
            val guardedRevision = maxOf(latest.triageRevision ?: 0, changed.revision)
            pendingMutations[key] = (existing ?: PendingChatMutations()).copy(
                triage = PendingTriage(
                    change = undoChange,
                    appliedAt = at,
                    alsoMarkRead = false,
                    expiresAt = at.plus(DEFAULT_PENDING_MUTATION_TTL),
                    baseRevision = latest.revision,
                    baseTriageRevision = guardedRevision
                )
            )
            syncPrompts()
        }
        publishState()
        return restored != null
    }

    /** Dismisses the active transient notice banner (or only when its id matches [id]). */
    @Synchronized
    fun dismissNotice(id: UUID? = null) {
        if (activeNotice == null) return
        if (id != null && activeNotice?.id != id) return
        activeNotice = null
        publishState()
    }

    /** Publishes an externally produced notice banner (for callers supplying custom triage handlers). */
    @Synchronized
    fun showNotice(notice: AidenUnifiedInboxNotice?) {
        activeNotice = notice
        publishState()
    }

    private fun applyLocalTriage(
        entry: AidenUnifiedInboxEntry,
        change: AidenChatTriageChange
    ): AidenUnifiedInboxNotice? {
        val at = now()
        var appliedAlsoMarkRead = false
        val updated = updateHostChat(entry.instanceId, entry.deviceId, entry.id) { before ->
            val alsoMarkRead = change.hidesRow && AidenInbox.alsoMarksRead(before, isOpen = false)
            appliedAlsoMarkRead = alsoMarkRead
            AidenInbox.applyingOptimisticTriage(
                change = change,
                summary = before,
                now = at,
                alsoMarkRead = alsoMarkRead
            )
        } ?: return null
        val before = updated.first
        val key = PendingChatKey(entry.instanceId, entry.deviceId, before.id)
        val existing = pendingMutations[key]
        pendingMutations[key] = (existing ?: PendingChatMutations()).copy(
            triage = PendingTriage(
                change = change,
                appliedAt = at,
                alsoMarkRead = appliedAlsoMarkRead,
                expiresAt = at.plus(DEFAULT_PENDING_MUTATION_TTL),
                baseRevision = before.revision,
                baseTriageRevision = before.triageRevision
            )
        )
        val undo = AidenInbox.undo(change, before, at)
        val revision = (before.triageRevision ?: 0) + 1
        val inboxNotice = AidenInboxNotice.Changed(
            change = change,
            chatId = before.id,
            undo = undo,
            revision = revision,
            postedAt = at
        )
        val notice = AidenUnifiedInboxNotice(
            instanceId = entry.instanceId,
            deviceId = entry.deviceId,
            chatId = before.id,
            notice = inboxNotice,
            beforeSummary = before
        )
        activeNotice = notice
        syncPrompts()
        publishState()
        return notice
    }

    private fun reconcilePendingMutations(
        incomingHosts: List<AidenUnifiedInboxHostInput>,
        at: Instant
    ): List<AidenUnifiedInboxHostInput> {
        if (pendingMutations.isEmpty()) return incomingHosts.toList()
        val liveHostKeys = incomingHosts.mapTo(HashSet(incomingHosts.size)) { it.instanceId to it.deviceId }
        pendingMutations.keys.removeAll { (it.instanceId to it.deviceId) !in liveHostKeys }
        if (pendingMutations.isEmpty()) return incomingHosts.toList()

        return incomingHosts.map { host ->
            val hostKeys = pendingMutations.keys.filter {
                it.instanceId == host.instanceId && it.deviceId == host.deviceId
            }
            if (hostKeys.isEmpty()) return@map host

            val incomingIds = host.chats.mapTo(HashSet(host.chats.size)) { it.id }
            for (key in hostKeys) {
                if (key.chatId !in incomingIds) {
                    if (host.isOnline) {
                        pendingMutations.remove(key)
                    } else {
                        val pending = pendingMutations[key]
                        if (pending != null) {
                            val next = pending.pruningExpired(at)
                            if (next.isEmpty) pendingMutations.remove(key) else pendingMutations[key] = next
                        }
                    }
                }
            }

            var changed = false
            val reconciledChats = ArrayList<AidenChatSummary>(host.chats.size)
            for (chat in host.chats) {
                val key = PendingChatKey(host.instanceId, host.deviceId, chat.id)
                val pending = pendingMutations[key]
                if (pending == null) {
                    reconciledChats.add(chat)
                    continue
                }
                val deleted = pending.deleted
                if (deleted != null) {
                    val expired = !at.isBefore(deleted.expiresAt)
                    val contradicted = chat.revision != deleted.baseRevision
                    if (expired || contradicted) {
                        pendingMutations.remove(key)
                        reconciledChats.add(chat)
                    } else {
                        changed = true
                    }
                    continue
                }

                var updatedChat = chat
                var nextMarkRead = pending.markRead
                if (nextMarkRead != null) {
                    val expired = !at.isBefore(nextMarkRead.expiresAt)
                    val confirmed = !chat.unread
                    val contradicted = chat.revision != nextMarkRead.baseRevision ||
                        chat.lastAssistantAt != nextMarkRead.baseLastAssistantAt ||
                        chat.lastAssistantMessageId != nextMarkRead.baseLastAssistantMessageId
                    if (expired || confirmed || contradicted) {
                        nextMarkRead = null
                    } else {
                        updatedChat = updatedChat.copy(unread = false).withoutHostPlacement()
                        changed = true
                    }
                }

                var nextTriage = pending.triage
                if (nextTriage != null) {
                    val expired = !at.isBefore(nextTriage.expiresAt)
                    val confirmed = isTriageConfirmed(nextTriage, chat, at)
                    val serverTriageRev = chat.triageRevision
                    val baseTriageRev = nextTriage.baseTriageRevision ?: 0
                    val contradicted = chat.revision != nextTriage.baseRevision ||
                        (serverTriageRev != null && serverTriageRev > baseTriageRev) ||
                        chat.displayRowState != AidenChatRowState.IDLE
                    if (expired || confirmed || contradicted) {
                        nextTriage = null
                    } else {
                        updatedChat = AidenInbox.applyingOptimisticTriage(
                            change = nextTriage.change,
                            summary = updatedChat,
                            now = nextTriage.appliedAt,
                            alsoMarkRead = nextTriage.alsoMarkRead
                        )
                        changed = true
                    }
                }

                val remaining = PendingChatMutations(markRead = nextMarkRead, triage = nextTriage)
                if (remaining.isEmpty) {
                    pendingMutations.remove(key)
                } else {
                    pendingMutations[key] = remaining
                }
                reconciledChats.add(updatedChat)
            }
            if (changed) host.copy(chats = reconciledChats) else host
        }
    }

    private fun isTriageConfirmed(
        pending: PendingTriage,
        incoming: AidenChatSummary,
        at: Instant
    ): Boolean {
        val signals = AidenInbox.Signals.of(incoming, isOpen = false)
        val change = pending.change
        change.pinned?.let { pinned ->
            if ((incoming.pinnedAt != null) != pinned) return false
        }
        change.done?.let { done ->
            if (AidenInbox.holdsDone(signals) != done) return false
        }
        when (change.snooze) {
            is AidenChatTriageChange.Snooze.Until -> {
                if (!AidenInbox.holdsSnooze(incoming.snoozedUntil, at)) return false
            }
            AidenChatTriageChange.Snooze.Wake -> {
                if (AidenInbox.holdsSnooze(incoming.snoozedUntil, at)) return false
            }
            null -> Unit
        }
        if (pending.alsoMarkRead && incoming.unread) return false
        return true
    }

    private data class PendingChatKey(
        val instanceId: String,
        val deviceId: String,
        val chatId: String
    )

    private data class PendingMarkRead(
        val expiresAt: Instant,
        val baseRevision: String,
        val baseLastAssistantAt: Instant?,
        val baseLastAssistantMessageId: String?
    )

    private data class PendingTriage(
        val change: AidenChatTriageChange,
        val appliedAt: Instant,
        val alsoMarkRead: Boolean,
        val expiresAt: Instant,
        val baseRevision: String,
        val baseTriageRevision: Int?
    )

    private data class PendingDelete(
        val expiresAt: Instant,
        val baseRevision: String
    )

    private data class PendingChatMutations(
        val markRead: PendingMarkRead? = null,
        val triage: PendingTriage? = null,
        val deleted: PendingDelete? = null
    ) {
        val isEmpty: Boolean get() = markRead == null && triage == null && deleted == null

        fun pruningExpired(at: Instant): PendingChatMutations = PendingChatMutations(
            markRead = markRead?.takeIf { at.isBefore(it.expiresAt) },
            triage = triage?.takeIf { at.isBefore(it.expiresAt) },
            deleted = deleted?.takeIf { at.isBefore(it.expiresAt) }
        )
    }

    private fun updateHostChat(
        instanceId: String,
        deviceId: String,
        chatId: String,
        transform: (AidenChatSummary) -> AidenChatSummary
    ): Pair<AidenChatSummary, AidenChatSummary>? {
        val currentHosts = _hosts.value
        val hostIndex = currentHosts.indexOfFirst {
            it.instanceId == instanceId && it.deviceId == deviceId
        }
        if (hostIndex < 0) return null
        val host = currentHosts[hostIndex]
        val chatIndex = host.chats.indexOfFirst { it.id == chatId }
        if (chatIndex < 0) return null
        val before = host.chats[chatIndex]
        val after = transform(before)
        val nextChats = host.chats.toMutableList()
        nextChats[chatIndex] = after
        val nextHosts = currentHosts.toMutableList()
        nextHosts[hostIndex] = host.copy(chats = nextChats)
        _hosts.value = nextHosts
        return before to after
    }

    // MARK: Prompt cards

    fun promptKeyFor(entry: AidenUnifiedInboxEntry): AidenPendingPromptKey? =
        if (entry.isBot || entry.chatSummary == null) null else AidenPendingPromptKey(entry.instanceId, entry.id)

    /** The prompt card state for [entry], or null when it should show its plain row. */
    fun promptCardFor(entry: AidenUnifiedInboxEntry): AidenInboxPromptCardState? {
        if (!entry.isOnline || entry.isBot) return null
        val chat = entry.chatSummary ?: return null
        if (chat.displayRowState != AidenChatRowState.NEEDS_APPROVAL &&
            chat.displayRowState != AidenChatRowState.NEEDS_INPUT
        ) return null
        val key = promptKeyFor(entry) ?: return null
        if (!promptLoader.showsCard(key)) return null
        return promptLoader.entry(key)
    }

    @Synchronized
    fun answerApproval(entry: AidenUnifiedInboxEntry, choice: AidenInboxApprovalChoice) {
        val key = promptKeyFor(entry) ?: return
        answerApproval(key, choice)
    }

    @Synchronized
    fun answerApproval(key: AidenPendingPromptKey, choice: AidenInboxApprovalChoice) {
        promptLoader.answer(key, choice)
        publishState()
    }

    @Synchronized
    fun answerQuestion(entry: AidenUnifiedInboxEntry, reply: AidenInboxQuestionReply) {
        val key = promptKeyFor(entry) ?: return
        answerQuestion(key, reply)
    }

    @Synchronized
    fun answerQuestion(key: AidenPendingPromptKey, reply: AidenInboxQuestionReply) {
        promptLoader.reply(key, reply)
        publishState()
    }

    private fun syncPrompts() {
        val snapshot = AidenUnifiedInbox.make(_hosts.value, now())
        val wanted = LinkedHashMap<AidenPendingPromptKey, Pair<String, Boolean>>()
        for (entry in snapshot.needsYou) {
            if (!entry.isOnline || entry.isBot) continue
            val chat = entry.chatSummary ?: continue
            if (chat.displayRowState != AidenChatRowState.NEEDS_APPROVAL &&
                chat.displayRowState != AidenChatRowState.NEEDS_INPUT
            ) continue
            val key = AidenPendingPromptKey(entry.instanceId, chat.id)
            if (!promptLoader.canRead(key)) continue
            wanted[key] = AidenPendingPromptLoader.version(chat) to
                (chat.displayRowState == AidenChatRowState.NEEDS_APPROVAL)
        }
        promptLoader.retain(wanted.keys)
        for ((key, spec) in wanted) {
            promptLoader.appear(key, spec.first, spec.second)
        }
    }

    // MARK: Catch Up

    /** Starts Catch Up from the store's current Needs-you rows and returns its first row. */
    @Synchronized
    fun startCatchUp(): AidenUnifiedInboxEntry? {
        val snapshot = AidenUnifiedInbox.make(_hosts.value, now())
        val handled = handledEntryKeys(snapshot)
        val queue = AidenCatchUpQueue(snapshot.needsYou.filterNot { it.key in handled })
        val first = queue.current
        if (first == null) {
            catchUpQueue = null
            catchUpEnding = queue.finish()
            publishState()
            return null
        }
        catchUpQueue = queue
        catchUpEnding = null
        publishState()
        return first
    }

    /** Moves Catch Up to its next row, or finishes it when that was the last. */
    @Synchronized
    fun advanceCatchUp(): AidenUnifiedInboxEntry? {
        val queue = catchUpQueue ?: return null
        val next = advancePastDeadHosts(queue, queue.advance())
        if (next == null) {
            catchUpQueue = null
            catchUpEnding = queue.finish()
        }
        publishState()
        return next
    }

    /** Skips the current Catch Up row and moves to the next one. */
    @Synchronized
    fun skipCatchUp(): AidenUnifiedInboxEntry? {
        val queue = catchUpQueue ?: return null
        val current = queue.current
        val first = if (current != null && !catchUpHostIsLive(current)) {
            queue.advance()
        } else {
            queue.skip()
        }
        val next = advancePastDeadHosts(queue, first)
        if (next == null) {
            catchUpQueue = null
            catchUpEnding = queue.finish()
        }
        publishState()
        return next
    }

    /** Ends Catch Up where it is; leaving rows behind reports [AidenCatchUpEnding.LEFT_EARLY]. */
    @Synchronized
    fun finishCatchUp(): AidenCatchUpEnding {
        val queue = catchUpQueue
        val ending = when {
            queue != null -> queue.finish()
            catchUpEnding != null -> catchUpEnding!!
            else -> AidenCatchUpEnding.ALL_CAUGHT_UP
        }
        catchUpQueue = null
        catchUpEnding = ending
        publishState()
        return ending
    }

    @Synchronized
    fun dismissCatchUpEnding() {
        catchUpEnding = null
        publishState()
    }

    private fun catchUpHostIsLive(entry: AidenUnifiedInboxEntry): Boolean {
        val host = _hosts.value.firstOrNull {
            it.instanceId == entry.instanceId && it.deviceId == entry.deviceId
        } ?: return false
        return host.isOnline && !host.isBlocked
    }

    private fun advancePastDeadHosts(
        queue: AidenCatchUpQueue,
        first: AidenUnifiedInboxEntry?
    ): AidenUnifiedInboxEntry? {
        var entry = first
        while (entry != null && !catchUpHostIsLive(entry)) {
            entry = queue.advance()
        }
        return entry
    }

    private fun settleCatchUpHost() {
        val queue = catchUpQueue ?: return
        val current = queue.current ?: return
        if (catchUpHostIsLive(current)) return
        val next = advancePastDeadHosts(queue, queue.advance())
        if (next == null) {
            catchUpQueue = null
            catchUpEnding = queue.finish()
        }
    }

    // MARK: Publishing

    @Synchronized
    private fun publishState() {
        val hosts = _hosts.value
        val machineIds = hosts.asSequence()
            .filterNot { it.isBlocked }
            .map { it.instanceId }
            .toSet()
        if (selectedMachineId != null && selectedMachineId !in machineIds) {
            selectedMachineId = null
        }
        val machineId = selectedMachineId
        val snapshot = AidenUnifiedInbox.make(hosts, now())
        val promptEntries = promptLoader.entries.value
        val promptFailures = promptLoader.failures.value
        val handled = handledEntryKeys(snapshot)
        val segment = selectedSegment
        val queue = catchUpQueue
        val entries = AidenUnifiedInbox.entries(snapshot, segment)
        val sections = AidenUnifiedInbox.sections(snapshot, segment)
        val visibleEntries = if (machineId == null) {
            entries
        } else {
            entries.filter { it.instanceId == machineId }
        }
        val visibleSections = if (machineId == null) {
            sections
        } else {
            sections.mapNotNull { section ->
                val filtered = section.entries.filter { it.instanceId == machineId }
                if (filtered.isEmpty()) null else section.copy(entries = filtered)
            }
        }
        _state.value = AidenUnifiedInboxState(
            segment = segment,
            entries = visibleEntries,
            sections = visibleSections,
            needsYouCount = (snapshot.needsYouCount - handled.size).coerceAtLeast(0),
            runningCount = snapshot.runningCount,
            needsYou = snapshot.needsYou,
            running = snapshot.running,
            recent = snapshot.recent,
            done = snapshot.done,
            machineCount = snapshot.machineCount,
            showsMachineBadges = snapshot.showsMachineBadges,
            selectedMachineId = machineId,
            catchUpQueue = queue,
            catchUpCurrent = queue?.current,
            catchUpRemainingCount = queue?.remainingCount ?: 0,
            catchUpEnding = catchUpEnding,
            promptEntries = promptEntries,
            promptFailures = promptFailures,
            answeredPromptKeys = promptLoader.answeredIDs,
            hosts = hosts,
            isLoading = isLoading,
            notice = activeNotice
        )
    }

    /**
     * Needs-you rows answered from their card, while their host still lists the
     * same row version. A newer turn, prompt or state makes the row wait again.
     */
    private fun handledEntryKeys(snapshot: AidenUnifiedInboxSnapshot): Set<String> {
        val answeredVersions = promptLoader.answeredVersions
        if (answeredVersions.isEmpty()) return emptySet()
        val handled = HashSet<String>()
        for (entry in snapshot.needsYou) {
            if (!entry.isOnline || entry.isBot) continue
            val chat = entry.chatSummary ?: continue
            val version = answeredVersions[AidenPendingPromptKey(entry.instanceId, chat.id)] ?: continue
            if (version == AidenPendingPromptLoader.version(chat)) handled += entry.key
        }
        return handled
    }

    // MARK: Live prompt source

    private fun hostFor(instanceId: String): AidenUnifiedInboxHostInput? =
        _hosts.value.firstOrNull { it.instanceId == instanceId }

    private fun promptAccess(instanceId: String): AidenInboxPromptAccess {
        val host = hostFor(instanceId) ?: return AIDEN_NO_PROMPT_ACCESS
        if (!host.isOnline || host.client == null) return AIDEN_NO_PROMPT_ACCESS
        val installation = host.installation
        val server = host.server
        if (installation == null && server == null) {
            return AidenInboxPromptAccess(
                canObserve = true,
                canRespondToApprovals = true,
                canWriteSchedules = true,
                canRespondToQuestions = true
            )
        }
        return aidenInboxPromptAccess(installation, server)
    }

    private fun promptClient(instanceId: String): AidenRemoteClient {
        val host = hostFor(instanceId)
        val client = host?.client
        if (host == null || !host.isOnline || client == null) throw AidenRemoteClientException.InstallationChanged
        return client
    }

    private fun livePromptSource(): AidenPendingPromptSource = AidenPendingPromptSource(
        access = { key -> promptAccess(key.instanceId) },
        events = { key ->
            val host = hostFor(key.instanceId)
            val client = host?.client
            if (host == null || !host.isOnline || client == null) emptyFlow() else client.currentRunEvents(key.chatId)
        },
        snapshot = { key ->
            val host = hostFor(key.instanceId)
            val client = host?.client
            if (host != null && host.isOnline && host.supportsPromptSnapshot && client != null) {
                AidenPendingPromptSnapshot { client.currentRunPendingPrompt(key.chatId) }
            } else {
                null
            }
        },
        respondToApproval = { key, runId, approvalId, choice ->
            val client = promptClient(key.instanceId)
            val scope = choice.scope.takeIf {
                choice.decision == AidenApprovalDecision.ALLOW && it != AidenApprovalScope.ONCE
            }
            client.respondToRunApproval(
                runId = runId,
                approvalId = approvalId,
                decision = choice.decision,
                scope = scope
            )
        },
        respondToQuestion = { key, runId, promptId, reply ->
            val client = promptClient(key.instanceId)
            client.respondToRunQuestion(
                runId = runId,
                promptId = promptId,
                response = AidenQuestionRespondRequest(
                    cancelled = false,
                    answers = listOf(AidenQuestionAnswer.Option(questionIndex = 0, answer = reply.answer))
                ),
                idempotencyKey = UUID.randomUUID()
            )
        },
        answered = { key ->
            onPromptAnswered(key)
            publishState()
        },
        settled = { key, settlement -> onPromptSettled(key, settlement) },
        copy = inboxPromptCopy
    )

    companion object {
        val DEFAULT_PENDING_MUTATION_TTL: Duration = Duration.ofSeconds(30)

        private val AIDEN_NO_PROMPT_ACCESS = AidenInboxPromptAccess(
            canObserve = false,
            canRespondToApprovals = false,
            canWriteSchedules = false,
            canRespondToQuestions = false
        )
    }
}
