package sbtbiswas.AidenOnTheGo.features.chat

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import sbtbiswas.AidenOnTheGo.models.AidenAgentSlider
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderPreference
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderResolver
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderState
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderStop
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderStopView
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderStrings
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderValidation
import sbtbiswas.AidenOnTheGo.models.AidenChatModelSelection
import sbtbiswas.AidenOnTheGo.models.AidenModelCatalog
import sbtbiswas.AidenOnTheGo.models.AidenThinkingLevels
import sbtbiswas.AidenOnTheGo.persistence.AidenModelPreferenceStore

/** What one paired computer's `GET /models` says about its Agent Slider. */
data class AidenAgentSliderHostSnapshot(
    val instanceId: String?,
    val catalog: AidenModelCatalog,
    /** The host sent a slider this build couldn't read. */
    val unreadable: Boolean = false,
    /** The Mac lists `chat:agent-slider` in `serverCapabilities` and this phone holds it. */
    val permitted: Boolean = true
)

/** One chat's effective Agent Slider selection and local unsent-pick state. */
data class AidenAgentSliderChatSnapshot(
    val instanceId: String,
    val chatId: String,
    val selection: AidenChatModelSelection,
    val chosenStopId: String? = null,
    /** A label to show in Custom when the catalog can't name the selected model. */
    val customModelLabel: String = "",
    val isBotChat: Boolean = false,
    /** False for a read-only presentation or a pairing that can no longer write chats. */
    val canWrite: Boolean = true,
    val isNewChat: Boolean = true,
    val hasUnsentPick: Boolean = false
)

/**
 * The Remote/app seam the Agent Slider controller reads and writes through. Production
 * adapts the coordinator and per-chat selection; tests supply fakes to hold writes open
 * and make them fail.
 */
interface AidenAgentSliderTransport {
    /** Loads the host's catalog and permissions, or null when no paired computer answers. */
    suspend fun fetchHost(instanceId: String?): AidenAgentSliderHostSnapshot?

    /** Writes a slider configuration; the phone is read-only in Settings, so default refuses. */
    suspend fun updateHost(
        instanceId: String?,
        stops: List<AidenAgentSliderStop>,
        homeStopId: String
    ): AidenAgentSliderHostSnapshot {
        throw UnsupportedOperationException("The Agent Slider is edited on your computer.")
    }

    /** Loads a chat's own selection and any unsent pick. */
    suspend fun fetchChat(instanceId: String, chatId: String): AidenAgentSliderChatSnapshot?

    /** Persists a stop/model choice for this chat (or for new chats when it is empty). */
    suspend fun updateChat(
        instanceId: String,
        chatId: String,
        selection: AidenChatModelSelection,
        chosenStopId: String?
    ): AidenAgentSliderChatSnapshot
}

enum class AidenAgentSliderLoadError { NOT_CONNECTED, FAILED }

enum class AidenAgentSliderSaveError { FAILED }

data class AidenAgentSliderSettingsUiState(
    val catalog: AidenModelCatalog? = null,
    val unreadable: Boolean = false,
    val isLoading: Boolean = false,
    val error: AidenAgentSliderLoadError? = null
)

data class AidenAgentSliderUiState(
    val instanceId: String? = null,
    val chatId: String? = null,
    val host: AidenAgentSliderHostSnapshot? = null,
    val chat: AidenAgentSliderChatSnapshot? = null,
    val isLoading: Boolean = false,
    val hostError: AidenAgentSliderLoadError? = null,
    val chatError: AidenAgentSliderLoadError? = null,
    val isSavingChat: Boolean = false,
    val chatSaveError: AidenAgentSliderSaveError? = null,
    val isSavingHost: Boolean = false,
    val hostSaveError: AidenAgentSliderSaveError? = null,
    val isSheetPresented: Boolean = false,
    val settings: AidenAgentSliderSettingsUiState = AidenAgentSliderSettingsUiState()
) {
    val catalog: AidenModelCatalog? get() = host?.catalog

    val slider: AidenAgentSlider? get() = catalog?.agentSlider

    /** True when the composer should replace the model menu with the Agent Slider pill. */
    val showsSlider: Boolean
        get() {
            val hostSnapshot = host ?: return false
            val chatSnapshot = chat ?: return false
            return hostSnapshot.permitted && !chatSnapshot.isBotChat && hostSnapshot.catalog.agentSlider != null
        }

    fun sliderState(strings: AidenAgentSliderStrings = AidenAgentSliderStrings.English): AidenAgentSliderState? {
        if (!showsSlider) return null
        val catalogSnapshot = catalog ?: return null
        val sliderSnapshot = catalogSnapshot.agentSlider ?: return null
        val chatSnapshot = chat ?: return null
        return AidenAgentSliderState(
            slider = sliderSnapshot,
            catalog = catalogSnapshot,
            selection = chatSnapshot.selection,
            chosenStopId = chatSnapshot.chosenStopId,
            strings = strings
        )
    }

    val sliderState: AidenAgentSliderState? get() = sliderState(AidenAgentSliderStrings.English)

    val currentStop: AidenAgentSliderStopView? get() = sliderState?.currentStop

    val canResetToHome: Boolean get() = sliderState?.canResetToHome == true

    val selection: AidenChatModelSelection? get() = chat?.selection

    fun customModelLabel(strings: AidenAgentSliderStrings = AidenAgentSliderStrings.English): String {
        val explicit = chat?.customModelLabel.orEmpty()
        if (explicit.isNotEmpty()) return explicit
        val providerId = selection?.providerId
        val modelId = selection?.modelId
        val model = catalog?.providers?.firstOrNull { it.id == providerId }
            ?.models?.firstOrNull { it.id == modelId }
        return model?.label ?: modelId ?: strings.modelUnavailable
    }

    val customModelLabel: String get() = customModelLabel(AidenAgentSliderStrings.English)

    /** What TalkBack reads for the composer pill or slider. */
    fun valueText(strings: AidenAgentSliderStrings = AidenAgentSliderStrings.English): String {
        val state = sliderState(strings)
        val custom = customModelLabel(strings)
        if (state == null) return custom
        return AidenAgentSliderResolver.valueText(state.views, state.position, custom, strings)
    }

    val canSelect: Boolean
        get() = showsSlider && chat?.let { it.canWrite && !it.isBotChat } == true && !isSavingHost
}

/**
 * Drives one chat's Agent Slider and the Settings read-only stops page. A choice shows
 * immediately, saves through [transport], and rolls back with an error when the save fails;
 * responses from an earlier computer or chat, or after [close], never land.
 */
class AidenAgentSliderController(
    private val scope: CoroutineScope,
    private val transport: AidenAgentSliderTransport,
    initialInstanceId: String? = null,
    initialChatId: String? = null
) {
    private val _state = MutableStateFlow(
        AidenAgentSliderUiState(instanceId = initialInstanceId, chatId = initialChatId)
    )
    val state: StateFlow<AidenAgentSliderUiState> = _state.asStateFlow()

    private var generation = 0L
    private var chatWrites = 0L
    private var hostWrites = 0L
    private var settingsReads = 0L
    private var loadJob: Job? = null
    private var chatSaveJob: Job? = null
    private var hostSaveJob: Job? = null
    private var settingsJob: Job? = null
    private var settingsLoadedInstanceId: String? = null
    private var closed = false

    /** Points the controller at one computer and chat. A change clears every prior answer. */
    fun bind(instanceId: String?, chatId: String?) {
        if (_state.value.instanceId == instanceId && _state.value.chatId == chatId) return
        generation += 1
        loadJob?.cancel()
        chatSaveJob?.cancel()
        hostSaveJob?.cancel()
        settingsJob?.cancel()
        settingsLoadedInstanceId = null
        _state.value = AidenAgentSliderUiState(instanceId = instanceId, chatId = chatId)
    }

    /** Stops all in-flight work. The controller can no longer launch updates. */
    fun close() {
        closed = true
        generation += 1
        loadJob?.cancel()
        chatSaveJob?.cancel()
        hostSaveJob?.cancel()
        settingsJob?.cancel()
    }

    fun load() {
        if (closed) return
        loadJob?.cancel()
        val started = scope.launch { refresh() }
        loadJob = started
    }

    fun retry() = load()

    /** Reads the host catalog and the bound chat's state. Keeps old values when a reread fails. */
    suspend fun refresh() {
        if (closed) return
        val current = _state.value
        val gen = generation
        val instance = current.instanceId
        val chatId = current.chatId
        _state.update {
            if (it.instanceId != instance || it.chatId != chatId) it
            else it.copy(isLoading = true, hostError = null, chatError = null)
        }

        var host: AidenAgentSliderHostSnapshot? = null
        var hostError: AidenAgentSliderLoadError? = null
        try {
            host = transport.fetchHost(instance)
            if (host == null) hostError = AidenAgentSliderLoadError.NOT_CONNECTED
        } catch (error: CancellationException) {
            throw error
        } catch (_: Exception) {
            hostError = AidenAgentSliderLoadError.FAILED
        }
        if (host != null) {
            val returnedInstance = host.instanceId
            if (returnedInstance != null && instance != null && returnedInstance != instance) {
                host = null
                hostError = AidenAgentSliderLoadError.FAILED
            }
        }

        var chatSnapshot: AidenAgentSliderChatSnapshot? = null
        var chatError: AidenAgentSliderLoadError? = null
        if (instance != null && chatId != null) {
            try {
                chatSnapshot = transport.fetchChat(instance, chatId)
                if (chatSnapshot == null) chatError = AidenAgentSliderLoadError.NOT_CONNECTED
            } catch (error: CancellationException) {
                throw error
            } catch (_: Exception) {
                chatError = AidenAgentSliderLoadError.FAILED
            }
            if (chatSnapshot != null &&
                (chatSnapshot.instanceId != instance || chatSnapshot.chatId != chatId)
            ) {
                chatSnapshot = null
                chatError = AidenAgentSliderLoadError.FAILED
            }
        }

        if (gen != generation || closed) return
        if (_state.value.instanceId != instance || _state.value.chatId != chatId) return
        _state.update { state ->
            state.copy(
                host = host ?: state.host,
                chat = chatSnapshot ?: state.chat,
                hostError = hostError,
                chatError = chatError,
                isLoading = false
            )
        }
    }

    fun setSheetPresented(shown: Boolean) {
        if (closed) return
        _state.update { it.copy(isSheetPresented = shown) }
    }

    /** Chooses a stop by id. Unavailable stops and a read-only chat are refused without a write. */
    fun selectStop(stopId: String): Boolean {
        if (closed) return false
        val current = _state.value
        if (!current.canSelect) return false
        val state = current.sliderState ?: return false
        val view = state.views.firstOrNull { it.id == stopId } ?: return false
        val selection = view.turnSelection ?: return false
        return applyOptimisticSelection(selection, stopId)
    }

    /** One stop left (-1) or right (+1), skipping stops that can't run. */
    fun step(direction: Int): Boolean {
        if (closed || (direction != 1 && direction != -1)) return false
        val state = _state.value.sliderState ?: return false
        val index = AidenAgentSliderResolver.step(state.views, state.position, direction) ?: return false
        return selectStop(state.views[index].id)
    }

    /** Back to the runnable home stop. */
    fun resetToHome(): Boolean {
        if (closed) return false
        val current = _state.value
        val state = current.sliderState ?: return false
        if (!state.canResetToHome) return false
        val home = state.views.getOrNull(state.homeIndex) ?: return false
        return selectStop(home.id)
    }

    fun stepAgentSlider(direction: Int): Boolean = step(direction)

    fun resetAgentSliderToHome(): Boolean = resetToHome()

    /** Other models: puts the chat on a catalog model and one of its levels, exactly. */
    fun selectModel(providerId: String, modelId: String, thinkingLevel: String?): Boolean {
        if (closed) return false
        val current = _state.value
        if (!current.canSelect) return false
        val catalog = current.catalog ?: return false
        val provider = catalog.providers.firstOrNull { it.id == providerId } ?: return false
        val model = provider.models.firstOrNull { it.id == modelId } ?: return false
        val levels = model.thinkingLevels.orEmpty()
        if (thinkingLevel != null &&
            (thinkingLevel !in AidenThinkingLevels.ALL || thinkingLevel !in levels)
        ) return false
        val selection = AidenChatModelSelection(provider.id, model.id, thinkingLevel)
        val chosen = current.chat?.chosenStopId?.takeIf { id ->
            val view = current.sliderState?.views?.firstOrNull { it.id == id }
            view != null && view.isAvailable && view.turnSelection == selection
        }
        return applyOptimisticSelection(selection, chosen)
    }

    private fun applyOptimisticSelection(selection: AidenChatModelSelection, chosenStopId: String?): Boolean {
        if (closed) return false
        val current = _state.value
        val previous = current.chat ?: return false
        if (!current.canSelect || previous.isBotChat || !previous.canWrite) return false
        val instance = current.instanceId ?: return false
        val chatId = previous.chatId.ifEmpty { current.chatId ?: return false }
        if (previous.selection == selection && previous.chosenStopId == chosenStopId) return true

        val next = previous.copy(
            selection = selection,
            chosenStopId = chosenStopId,
            customModelLabel = "",
            hasUnsentPick = true
        )
        val gen = generation
        chatWrites += 1
        val write = chatWrites
        _state.update { state ->
            if (state.chat != previous) state
            else state.copy(chat = next, isSavingChat = true, chatSaveError = null)
        }

        chatSaveJob?.cancel()
        val job = scope.launch {
            try {
                val settled = transport.updateChat(instance, chatId, selection, chosenStopId)
                if (gen != generation || write != chatWrites || closed) return@launch
                if (_state.value.instanceId != instance || _state.value.chatId != chatId) return@launch
                if (settled.instanceId != instance || settled.chatId != chatId) {
                    rollbackChat(previous, write)
                    return@launch
                }
                _state.update {
                    if (it.instanceId != instance || it.chatId != chatId) it
                    else it.copy(chat = settled, isSavingChat = false, chatSaveError = null)
                }
            } catch (error: CancellationException) {
                if (gen == generation && write == chatWrites && !closed) rollbackChat(previous, write)
                throw error
            } catch (_: Exception) {
                if (gen != generation || write != chatWrites || closed) return@launch
                rollbackChat(previous, write)
            }
        }
        chatSaveJob = job
        return true
    }

    private fun rollbackChat(previous: AidenAgentSliderChatSnapshot, write: Long) {
        if (write != chatWrites) return
        _state.update {
            it.copy(chat = previous, isSavingChat = false, chatSaveError = AidenAgentSliderSaveError.FAILED)
        }
    }

    /**
     * The chat's own model caught up with the phone's pick: a turn was sent or the chat
     * revision advanced. Later model changes from the Mac or another device may sync again.
     */
    fun markChatSynced() {
        if (closed) return
        _state.update { state ->
            val chat = state.chat ?: return@update state
            if (!chat.hasUnsentPick) state else state.copy(chat = chat.copy(hasUnsentPick = false))
        }
    }

    /** Adopts selection resolved elsewhere (for example when the chat refreshes) without a write. */
    fun updateChatSelection(
        selection: AidenChatModelSelection,
        chosenStopId: String? = _state.value.chat?.chosenStopId,
        customModelLabel: String? = _state.value.chat?.customModelLabel
    ) {
        if (closed) return
        _state.update { state ->
            val chat = state.chat ?: return@update state
            state.copy(
                chat = chat.copy(
                    selection = selection,
                    chosenStopId = chosenStopId,
                    customModelLabel = customModelLabel.orEmpty()
                )
            )
        }
    }

    /** Adopts a catalog resolved elsewhere (for example the chat's own catalog read). */
    fun updateHostSnapshot(host: AidenAgentSliderHostSnapshot?) {
        if (closed) return
        _state.update { state ->
            if (host != null && host.instanceId != null && state.instanceId != null && host.instanceId != state.instanceId) state
            else state.copy(host = host, hostError = null)
        }
    }

    /** Saves a changed slider configuration, showing it at once and rolling back on refusal. */
    fun saveSliderConfig(stops: List<AidenAgentSliderStop>, homeStopId: String): Boolean {
        val current = _state.value
        val previousHost = current.host ?: return false
        if (!previousHost.permitted || current.isSavingHost || closed) return false
        val slider = try {
            AidenAgentSlider(stops, homeStopId)
        } catch (_: Exception) {
            return false
        }
        if (!AidenAgentSliderValidation.isValidSlider(slider)) return false
        val instance = current.instanceId
        val gen = generation
        hostWrites += 1
        val write = hostWrites
        val previousSettings = current.settings
        val optimisticHost = previousHost.copy(catalog = previousHost.catalog.copy(agentSlider = slider))
        val optimisticSettings = if (current.settings.catalog != null) {
            current.settings.copy(catalog = current.settings.catalog.copy(agentSlider = slider))
        } else {
            current.settings
        }
        _state.update { state ->
            state.copy(
                host = optimisticHost,
                settings = optimisticSettings,
                isSavingHost = true,
                hostSaveError = null
            )
        }
        hostSaveJob?.cancel()
        val job = scope.launch {
            try {
                val settled = transport.updateHost(instance, stops, homeStopId)
                if (gen != generation || write != hostWrites || closed) return@launch
                if (settled.instanceId != null && instance != null && settled.instanceId != instance) {
                    rollbackHost(previousHost, previousSettings, write)
                    return@launch
                }
                _state.update { state ->
                    state.copy(
                        host = settled,
                        settings = if (state.settings.catalog != null) {
                            state.settings.copy(catalog = settled.catalog, unreadable = settled.unreadable)
                        } else {
                            state.settings
                        },
                        isSavingHost = false,
                        hostSaveError = null
                    )
                }
            } catch (error: CancellationException) {
                if (gen == generation && write == hostWrites && !closed) {
                    rollbackHost(previousHost, previousSettings, write)
                }
                throw error
            } catch (_: Exception) {
                if (gen != generation || write != hostWrites || closed) return@launch
                rollbackHost(previousHost, previousSettings, write)
            }
        }
        hostSaveJob = job
        return true
    }

    private fun rollbackHost(
        previousHost: AidenAgentSliderHostSnapshot,
        previousSettings: AidenAgentSliderSettingsUiState,
        write: Long
    ) {
        if (write != hostWrites) return
        _state.update {
            it.copy(
                host = previousHost,
                settings = previousSettings,
                isSavingHost = false,
                hostSaveError = AidenAgentSliderSaveError.FAILED
            )
        }
    }

    /** Loads Settings → Agent Slider's stops, keeping them while a Try again rereads. */
    fun loadSettings() {
        if (closed) return
        settingsJob?.cancel()
        val started = scope.launch { refreshSettings() }
        settingsJob = started
    }

    fun retrySettings() = loadSettings()

    suspend fun refreshSettings() {
        if (closed) return
        val gen = generation
        val instance = _state.value.instanceId
        settingsReads += 1
        val read = settingsReads
        if (instance == null) {
            _state.update {
                it.copy(settings = it.settings.copy(isLoading = false, error = AidenAgentSliderLoadError.NOT_CONNECTED))
            }
            settingsLoadedInstanceId = null
            return
        }
        val changedComputer = settingsLoadedInstanceId != instance
        if (changedComputer) settingsLoadedInstanceId = instance
        _state.update { state ->
            val settings = state.settings
            val next = if (changedComputer) {
                AidenAgentSliderSettingsUiState(isLoading = true)
            } else {
                settings.copy(isLoading = settings.catalog == null, error = null)
            }
            state.copy(settings = next)
        }

        var snapshot: AidenAgentSliderHostSnapshot? = null
        var failure: AidenAgentSliderLoadError? = null
        try {
            snapshot = transport.fetchHost(instance)
            if (snapshot == null) failure = AidenAgentSliderLoadError.NOT_CONNECTED
        } catch (error: CancellationException) {
            if (gen == generation && read == settingsReads) {
                _state.update { it.copy(settings = it.settings.copy(isLoading = false)) }
            }
            throw error
        } catch (_: Exception) {
            failure = AidenAgentSliderLoadError.FAILED
        }
        if (snapshot != null) {
            val returned = snapshot.instanceId
            if (returned != null && returned != instance) {
                snapshot = null
                failure = AidenAgentSliderLoadError.FAILED
            }
        }
        if (gen != generation || read != settingsReads || closed) return
        if (_state.value.instanceId != instance) return
        val loaded = snapshot
        _state.update { state ->
            val settings = state.settings
            state.copy(
                settings = settings.copy(
                    catalog = loaded?.catalog ?: settings.catalog,
                    unreadable = loaded?.unreadable ?: settings.unreadable,
                    isLoading = false,
                    error = if (loaded == null) failure ?: AidenAgentSliderLoadError.FAILED else null
                )
            )
        }
    }
}

/**
 * A transport backed by [AidenModelPreferenceStore] for chat picks. The app supplies the
 * host/catalog loader, the chat-state snapshot, and (where the host supports it) the config
 * writer. New chats remember the choice later new chats start with; existing chats remember
 * an unsent pick for that chat alone.
 */
class AidenAgentSliderPreferenceTransport(
    private val store: AidenModelPreferenceStore,
    private val hostLoader: suspend (String?) -> AidenAgentSliderHostSnapshot?,
    private val chatLoader: (String, String) -> AidenAgentSliderChatSnapshot?,
    private val hostUpdater: (suspend (String?, List<AidenAgentSliderStop>, String) -> AidenAgentSliderHostSnapshot)? = null,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO
) : AidenAgentSliderTransport {
    private val chats = mutableMapOf<Pair<String, String>, AidenAgentSliderChatSnapshot>()
    /** Serializes persistence so an older cancelled write never lands after a newer one. */
    private val writeMutex = Mutex()

    override suspend fun fetchHost(instanceId: String?): AidenAgentSliderHostSnapshot? = hostLoader(instanceId)

    override suspend fun updateHost(
        instanceId: String?,
        stops: List<AidenAgentSliderStop>,
        homeStopId: String
    ): AidenAgentSliderHostSnapshot {
        val updater = hostUpdater
            ?: throw UnsupportedOperationException("The Agent Slider is edited on your computer.")
        return updater(instanceId, stops, homeStopId)
    }

    override suspend fun fetchChat(instanceId: String, chatId: String): AidenAgentSliderChatSnapshot? {
        val snapshot = chatLoader(instanceId, chatId) ?: return null
        synchronized(chats) { chats[instanceId to chatId] = snapshot }
        return snapshot
    }

    override suspend fun updateChat(
        instanceId: String,
        chatId: String,
        selection: AidenChatModelSelection,
        chosenStopId: String?
    ): AidenAgentSliderChatSnapshot {
        require(selection.providerId != null && selection.modelId != null) { "A model needs its provider." }
        val key = instanceId to chatId
        val previous = chatLoader(instanceId, chatId) ?: synchronized(chats) { chats[key] }
            ?: AidenAgentSliderChatSnapshot(instanceId = instanceId, chatId = chatId, selection = selection)
        val preference = AidenAgentSliderPreference.of(selection, chosenStopId)
        withContext(ioDispatcher) {
            writeMutex.withLock {
                store.remember(
                    instanceId = instanceId,
                    selection = selection,
                    asDefault = previous.isNewChat,
                    sliderStopId = chosenStopId
                )
                if (!previous.isNewChat) {
                    store.rememberChatAgentSliderPreference(instanceId, chatId, preference)
                }
            }
        }
        val settled = previous.copy(
            selection = selection,
            chosenStopId = chosenStopId,
            customModelLabel = "",
            hasUnsentPick = true
        )
        synchronized(chats) { chats[key] = settled }
        return settled
    }
}
