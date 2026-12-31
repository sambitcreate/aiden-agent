package sbtbiswas.AidenOnTheGo.models

import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import kotlin.math.abs

/**
 * Localized words the Agent Slider resolver puts in views and accessibility values.
 * The defaults match iOS `AidenAgentSliderResolver` so unit tests and non-UI callers
 * get the same English copy; Compose callers supply strings from `strings_agent_slider.xml`.
 */
data class AidenAgentSliderStrings(
    val customLabel: String = "Custom",
    val customValueTemplate: String = "Custom: %1\$s",
    val detailSeparator: String = " · ",
    val modelOnComputer: String = "A model on your computer",
    val noModelChosen: String = "No model chosen",
    val modelUnavailable: String = "Model unavailable",
    val chooseModel: String = "Choose a model on your computer",
    val signIn: String = "Sign in on your computer",
    val signInToProviderTemplate: String = "Sign in to %1\$s on your computer",
    val providerMissing: String = "Its provider was removed on your computer",
    val modelMissing: String = "Its model isn't on your computer",
    val hidden: String = "Hidden in Settings on your computer",
    val computerOnly: String = "Only on your computer",
    val unknownAvailability: String = "Update Aiden to use this stop",
    val effortOff: String = "Off",
    val effortMinimal: String = "Minimal",
    val effortLow: String = "Low",
    val effortMedium: String = "Medium",
    val effortHigh: String = "High",
    val effortXhigh: String = "Extra high",
    val effortMax: String = "Maximum"
) {
    fun format(template: String, value: String): String = template.replace("%1\$s", value)

    companion object {
        val English = AidenAgentSliderStrings()
    }
}

/**
 * One stop as the composer shows it: its words and whether a turn can run on it from this
 * phone. Ported from `AidenAgentSliderStopView` in iOS.
 */
data class AidenAgentSliderStopView(
    val stop: AidenAgentSliderStop,
    /** The model's display name; null for a "Choose a model" stop. */
    val modelLabel: String?,
    /** The effort in words ("High"); null when the stop sets no level. */
    val effortLabel: String?,
    val isAvailable: Boolean,
    /** Why the stop can't run, in words ("Sign in to Anthropic on your computer"). */
    val reasonText: String?,
    val strings: AidenAgentSliderStrings = AidenAgentSliderStrings.English
) {
    val id: String get() = stop.id
    val label: String get() = stop.label

    /** The model, the effort, or why the stop can't run, as one line. */
    val detail: String
        get() {
            if (!reasonText.isNullOrEmpty() && !isAvailable) return reasonText
            return listOfNotNull(modelLabel, effortLabel).joinToString(strings.detailSeparator)
        }

    /**
     * What a turn on this stop sends: the stop's provider, model and level, exactly.
     * Null for a stop that can't run.
     */
    val turnSelection: AidenChatModelSelection?
        get() {
            if (!isAvailable) return null
            val providerId = stop.providerId ?: return null
            val modelId = stop.modelId ?: return null
            return AidenChatModelSelection(providerId, modelId, stop.thinkingLevel)
        }
}

/** Where the chat sits on the slider. */
data class AidenAgentSliderPosition(
    /** The stop the chat sits on; null in Custom. */
    val stopIndex: Int?,
    /** Where the thumb rests: the stop, or the home stop in Custom. */
    val thumbIndex: Int
) {
    val isCustom: Boolean get() = stopIndex == null

    companion object {
        fun custom(homeIndex: Int): AidenAgentSliderPosition = AidenAgentSliderPosition(stopIndex = null, thumbIndex = homeIndex)

        fun onStop(index: Int): AidenAgentSliderPosition = AidenAgentSliderPosition(stopIndex = index, thumbIndex = index)
    }
}

/** One drag on the slider's track. */
class AidenAgentSliderDrag {
    /** The stop under a drag that hasn't landed yet. */
    var previewIndex: Int? = null
        private set

    /** The drag started upright. */
    var isIgnored: Boolean = false
        private set

    /**
     * The drag moved by the given translation, over the stop [stop] (null: none can run).
     * A drag that starts upright is left to the sheet's scroll and lands nowhere.
     */
    fun moved(translationWidth: Float, translationHeight: Float, stop: Int?) {
        if (isIgnored) return
        if (previewIndex == null && abs(translationHeight) >= abs(translationWidth)) {
            isIgnored = true
            return
        }
        previewIndex = stop ?: previewIndex
    }

    /** The drag ended: the stop it lands on, if any. The next drag starts fresh. */
    fun ended(): Int? {
        val result = if (isIgnored) null else previewIndex
        reset()
        return result
    }

    fun reset() {
        previewIndex = null
        isIgnored = false
    }

    companion object {
        /**
         * The runnable stop nearest [location] on a track [width] wide whose stops are spread
         * evenly between [inset] from each end.
         */
        fun nearestAvailableStop(
            isAvailable: List<Boolean>,
            location: Float,
            width: Float,
            inset: Float
        ): Int? {
            if (isAvailable.isEmpty()) return null
            val span = maxOf(width - inset * 2f, 0f)
            val gaps = maxOf(isAvailable.size - 1, 1).toFloat()
            fun x(index: Int): Float = inset + span * index.toFloat() / gaps
            return isAvailable.indices
                .filter { isAvailable[it] }
                .minByOrNull { abs(x(it) - location) }
        }
    }
}

/**
 * The phone's Agent Slider rules, matching the Mac's composer: the active stop is the one the
 * person chose while the chat runs on it, else the first exact match on the chat's provider,
 * model and level. No match is Custom, and a step skips stops that can't run. Nothing here
 * substitutes another model for a stop.
 */
object AidenAgentSliderResolver {
    /** `BOT_THINKING_LEVEL_LABELS` in `renderer/shared/bot-routine-models.ts`. */
    fun effortLabel(level: String?, strings: AidenAgentSliderStrings = AidenAgentSliderStrings.English): String? =
        when (level) {
            "off" -> strings.effortOff
            "minimal" -> strings.effortMinimal
            "low" -> strings.effortLow
            "medium" -> strings.effortMedium
            "high" -> strings.effortHigh
            "xhigh" -> strings.effortXhigh
            "max" -> strings.effortMax
            else -> null
        }

    /**
     * The reason a stop can't run, as the slider says it. The slider is changed on the
     * computer, so each reason says what to do there; it names the provider only by its
     * display name, never its id.
     */
    fun reasonText(
        availability: AidenAgentSliderAvailability,
        providerLabel: String?,
        strings: AidenAgentSliderStrings = AidenAgentSliderStrings.English
    ): String? = when (availability) {
        AidenAgentSliderAvailability.READY -> null
        AidenAgentSliderAvailability.UNASSIGNED -> strings.chooseModel
        AidenAgentSliderAvailability.NOT_SIGNED_IN ->
            if (providerLabel != null) {
                strings.format(strings.signInToProviderTemplate, providerLabel)
            } else {
                strings.signIn
            }
        AidenAgentSliderAvailability.PROVIDER_MISSING -> strings.providerMissing
        AidenAgentSliderAvailability.MODEL_MISSING -> strings.modelMissing
        AidenAgentSliderAvailability.HIDDEN -> strings.hidden
        AidenAgentSliderAvailability.COMPUTER_ONLY -> strings.computerOnly
        AidenAgentSliderAvailability.UNKNOWN -> strings.unknownAvailability
    }

    /**
     * Each stop's words and whether it can run. A stop runs only when the Mac says it is ready
     * and this phone's catalog lists its model under its provider, so a turn can name it.
     * Words come from the Mac's display names, then this phone's catalog; an id is never shown.
     */
    fun views(
        slider: AidenAgentSlider,
        catalog: AidenModelCatalog,
        strings: AidenAgentSliderStrings = AidenAgentSliderStrings.English
    ): List<AidenAgentSliderStopView> = slider.stops.map { stop ->
        val provider = stop.providerId?.let { id -> catalog.providers.firstOrNull { it.id == id } }
        val model = stop.modelId?.let { id -> provider?.models?.firstOrNull { it.id == id } }
        var availability = stop.availability
        if (availability == AidenAgentSliderAvailability.READY && model == null) {
            availability = AidenAgentSliderAvailability.MODEL_MISSING
        }
        val modelLabel = model?.label ?: stop.modelLabel
            ?: if (stop.modelId != null) strings.modelOnComputer else null
        AidenAgentSliderStopView(
            stop = stop,
            modelLabel = modelLabel,
            effortLabel = effortLabel(stop.thinkingLevel, strings),
            isAvailable = availability == AidenAgentSliderAvailability.READY,
            reasonText = reasonText(availability, stop.providerLabel ?: provider?.label, strings),
            strings = strings
        )
    }

    fun homeStopIndex(slider: AidenAgentSlider): Int {
        val index = slider.stops.indexOfFirst { it.id == slider.homeStopId }
        return if (index >= 0) index else ((slider.stops.size - 1) / 2).coerceAtLeast(0)
    }

    /**
     * The stop the chat sits on. The stop the person chose, by id, while the chat still runs
     * on it, so two stops that resolve to the same model and level stay apart; otherwise the
     * first stop naming this provider, model and level (an absent level matches only an absent
     * level). Null is Custom.
     */
    fun activeStopIndex(
        slider: AidenAgentSlider,
        selection: AidenChatModelSelection,
        chosenStopId: String? = null
    ): Int? {
        val providerId = selection.providerId ?: return null
        val modelId = selection.modelId ?: return null
        fun matches(stop: AidenAgentSliderStop): Boolean =
            stop.providerId == providerId && stop.modelId == modelId && stop.thinkingLevel == selection.thinkingLevel

        if (chosenStopId != null) {
            val index = slider.stops.indexOfFirst { it.id == chosenStopId }
            if (index >= 0 && matches(slider.stops[index])) return index
        }
        return slider.stops.indexOfFirst(::matches).takeIf { it >= 0 }
    }

    /**
     * Where the chat sits. No matching stop is Custom, and so is a slider on which no stop
     * can run.
     */
    fun position(
        slider: AidenAgentSlider,
        views: List<AidenAgentSliderStopView>,
        selection: AidenChatModelSelection,
        chosenStopId: String? = null
    ): AidenAgentSliderPosition {
        val home = homeStopIndex(slider)
        val index = activeStopIndex(slider, selection, chosenStopId)
        if (index == null || views.none { it.isAvailable }) {
            return AidenAgentSliderPosition(stopIndex = null, thumbIndex = home)
        }
        return AidenAgentSliderPosition(stopIndex = index, thumbIndex = index)
    }

    /**
     * The stop one step left (-1) or right (+1) of the chat's, skipping stops that can't run.
     * Custom starts from the home stop; when nothing is that way, a runnable home stop is the
     * step. Null when the step goes nowhere.
     */
    fun step(
        views: List<AidenAgentSliderStopView>,
        from: AidenAgentSliderPosition,
        direction: Int
    ): Int? {
        require(direction == 1 || direction == -1) { "direction must be -1 or 1" }
        var index = from.thumbIndex + direction
        while (index in views.indices) {
            if (views[index].isAvailable) return index
            index += direction
        }
        if (from.isCustom && from.thumbIndex in views.indices && views[from.thumbIndex].isAvailable) {
            return from.thumbIndex
        }
        return null
    }

    /** What VoiceOver or TalkBack reads for the slider. */
    fun valueText(
        views: List<AidenAgentSliderStopView>,
        position: AidenAgentSliderPosition,
        customModelLabel: String,
        strings: AidenAgentSliderStrings = AidenAgentSliderStrings.English
    ): String {
        val index = position.stopIndex
        if (index == null || index !in views.indices) {
            return strings.format(strings.customValueTemplate, customModelLabel)
        }
        val view = views[index]
        val parts = listOfNotNull(
            view.label,
            view.modelLabel ?: strings.noModelChosen,
            view.effortLabel,
            if (view.isAvailable) null else view.reasonText
        )
        return parts.joinToString(", ")
    }

    /**
     * Effective route selection matching iOS `AidenChatModelAuthority.resolvedSelection`.
     * With [exactLevels] (the Agent Slider), a missing level is a choice rather than a cue to
     * apply the model's default, and a new chat with nothing chosen starts on the Mac's
     * `defaults` model and level.
     */
    fun resolvedSelection(
        chat: AidenChat,
        catalog: AidenModelCatalog?,
        selectedProviderId: String?,
        selectedModelId: String?,
        selectedThinkingLevel: String?,
        remembered: AidenChatModelSelection? = null,
        hasExplicitSelection: Boolean = false,
        exactLevels: Boolean = false
    ): AidenChatModelSelection {
        if (chat.isBotChat) {
            val provider = catalog?.providers?.firstOrNull { it.id == chat.providerId }
            val model = provider?.models?.firstOrNull { it.id == chat.modelId }
            return AidenChatModelSelection(
                providerId = chat.providerId,
                modelId = chat.modelId,
                thinkingLevel = model?.effectiveThinkingLevel
            )
        }

        if (catalog == null) {
            if (!hasExplicitSelection && chat.messages.isNotEmpty() && chat.providerId != null && chat.modelId != null) {
                return AidenChatModelSelection(
                    providerId = chat.providerId,
                    modelId = chat.modelId,
                    thinkingLevel = if (selectedProviderId == chat.providerId && selectedModelId == chat.modelId) {
                        selectedThinkingLevel
                    } else {
                        null
                    }
                )
            }
            return AidenChatModelSelection(
                providerId = selectedProviderId,
                modelId = selectedModelId,
                thinkingLevel = selectedThinkingLevel
            )
        }

        if (!hasExplicitSelection && chat.messages.isNotEmpty()) {
            ownSelection(
                chat = chat,
                catalog = catalog,
                selectedProviderId = selectedProviderId,
                selectedModelId = selectedModelId,
                selectedThinkingLevel = selectedThinkingLevel,
                exactLevels = exactLevels
            )?.let { return it }
        }
        if (!hasExplicitSelection) {
            rememberedSelection(remembered, catalog, exactLevels)?.let { return it }
        }

        var providerId = selectedProviderId
        if (providerId == null || catalog.providers.none { it.id == providerId }) {
            providerId = catalog.defaults["providerId"] ?: catalog.visibleProviders.firstOrNull()?.id
        }
        val provider = catalog.providers.firstOrNull { it.id == providerId }
        var modelId = selectedModelId
        if (modelId == null || provider?.models?.any { it.id == modelId } != true) {
            modelId = catalog.defaults["modelId"]?.takeIf { candidate ->
                provider?.models?.any { it.id == candidate } == true
            } ?: provider?.visibleModels?.firstOrNull()?.id
        }
        val model = provider?.models?.firstOrNull { it.id == modelId }
        if (exactLevels) {
            val keepsModel = providerId == selectedProviderId && modelId == selectedModelId
            val isMacDefault = providerId == catalog.defaults["providerId"] && modelId == catalog.defaults["modelId"]
            val macLevel = catalog.defaults["thinkingLevel"]?.takeIf { level ->
                model?.thinkingLevels?.contains(level) == true
            }
            return AidenChatModelSelection(
                providerId = providerId,
                modelId = modelId,
                thinkingLevel = if (keepsModel) selectedThinkingLevel else if (isMacDefault) macLevel else null
            )
        }
        return AidenChatModelSelection(
            providerId = providerId,
            modelId = modelId,
            thinkingLevel = selectedThinkingLevel ?: model?.effectiveThinkingLevel
        )
    }

    /**
     * The chat's own provider/model pair, when the host still offers it. Hidden models stay
     * usable here, as they do for existing chats on the Mac. With [exactLevels] the level is
     * the chat's saved one exactly; a chat with no saved level runs on the model's own setting.
     */
    fun ownSelection(
        chat: AidenChat,
        catalog: AidenModelCatalog,
        selectedProviderId: String?,
        selectedModelId: String?,
        selectedThinkingLevel: String?,
        exactLevels: Boolean = false
    ): AidenChatModelSelection? {
        val providerId = chat.providerId ?: return null
        val modelId = chat.modelId ?: return null
        val provider = catalog.providers.firstOrNull { it.id == providerId } ?: return null
        val model = provider.models.firstOrNull { it.id == modelId } ?: return null
        if (exactLevels) {
            return AidenChatModelSelection(providerId = providerId, modelId = modelId, thinkingLevel = chat.thinkingLevel)
        }
        val keepsLevel = selectedProviderId == providerId && selectedModelId == modelId
        val levels = model.thinkingLevels.orEmpty()
        val thinkingLevel = selectedThinkingLevel?.takeIf { keepsLevel && it in levels } ?: model.effectiveThinkingLevel
        return AidenChatModelSelection(providerId = providerId, modelId = modelId, thinkingLevel = thinkingLevel)
    }

    /**
     * The per-host remembered choice applies only while the host's current inventory still
     * offers it as a visible provider/model pair. A missing or hidden pair returns null so the
     * caller falls back to the chat's pair and then the host defaults; a stale thinking level
     * falls back to the model's own default unless [exactLevels] is on.
     */
    fun rememberedSelection(
        remembered: AidenChatModelSelection?,
        catalog: AidenModelCatalog,
        exactLevels: Boolean = false
    ): AidenChatModelSelection? {
        val providerId = remembered?.providerId ?: return null
        val modelId = remembered.modelId ?: return null
        val provider = catalog.visibleProviders.firstOrNull { it.id == providerId } ?: return null
        val model = provider.visibleModels.firstOrNull { it.id == modelId } ?: return null
        val levels = model.thinkingLevels.orEmpty()
        val thinkingLevel = remembered.thinkingLevel?.takeIf { it in levels }
            ?: if (exactLevels) null else model.effectiveThinkingLevel
        return AidenChatModelSelection(providerId = providerId, modelId = modelId, thinkingLevel = thinkingLevel)
    }

    /**
     * The slider this chat's composer offers, or null when it keeps the model menu: Bot chats
     * never show it, and it needs the Mac's slider, the host's `chat:agent-slider` offer and
     * this phone's negotiated grant.
     */
    fun availableSlider(
        chat: AidenChat,
        catalog: AidenModelCatalog?,
        serverCapabilities: Collection<AidenRemoteCapability>?,
        capabilities: Collection<AidenRemoteCapability>
    ): AidenAgentSlider? {
        if (chat.isBotChat) return null
        val slider = catalog?.agentSlider ?: return null
        if (serverCapabilities?.contains(AidenRemoteCapability.CHAT_AGENT_SLIDER) != true) return null
        if (!capabilities.contains(AidenRemoteCapability.CHAT_AGENT_SLIDER)) return null
        return slider
    }
}

/** The slider as one chat's composer sees it. */
data class AidenAgentSliderState(
    val slider: AidenAgentSlider,
    val views: List<AidenAgentSliderStopView>,
    val position: AidenAgentSliderPosition
) {
    val homeIndex: Int get() = AidenAgentSliderResolver.homeStopIndex(slider)

    /** The stop the chat sits on, or null in Custom. */
    val currentStop: AidenAgentSliderStopView?
        get() = position.stopIndex?.let { views.getOrNull(it) }

    /** Reset to home applies only when home can run and the chat isn't on it. */
    val canResetToHome: Boolean
        get() = homeIndex in views.indices && views[homeIndex].isAvailable && position.stopIndex != homeIndex

    companion object {
        operator fun invoke(
            slider: AidenAgentSlider,
            catalog: AidenModelCatalog,
            selection: AidenChatModelSelection,
            chosenStopId: String? = null,
            strings: AidenAgentSliderStrings = AidenAgentSliderStrings.English
        ): AidenAgentSliderState {
            val views = AidenAgentSliderResolver.views(slider, catalog, strings)
            return AidenAgentSliderState(
                slider = slider,
                views = views,
                position = AidenAgentSliderResolver.position(slider, views, selection, chosenStopId)
            )
        }
    }
}

/**
 * Who shows the Agent Slider sheet across a view rebuild. The newest view to appear owns the
 * sheet; only its own close, outside a shell rebuild, is the person closing it.
 */
class AidenAgentSliderPresentationState {
    var isPresented: Boolean = false
    private var presenter: String? = null

    fun appeared(id: String) {
        presenter = id
    }

    fun disappeared(id: String) {
        if (presenter == id) presenter = null
    }

    fun isShownBy(id: String): Boolean = isPresented && presenter == id

    fun closedBy(id: String, whileRebuilding: Boolean) {
        if (presenter != id || whileRebuilding) return
        isPresented = false
    }
}

/**
 * Device-local Agent Slider/thinking preference: the chosen provider, model, level and the
 * stop id the person last put this chat (or new chats) on. Only opaque catalog identifiers.
 */
data class AidenAgentSliderPreference(
    val providerId: String?,
    val modelId: String?,
    val thinkingLevel: String? = null,
    val stopId: String? = null
) {
    val selection: AidenChatModelSelection
        get() = AidenChatModelSelection(providerId, modelId, thinkingLevel)

    companion object {
        fun of(selection: AidenChatModelSelection, stopId: String? = null): AidenAgentSliderPreference =
            AidenAgentSliderPreference(
                providerId = selection.providerId,
                modelId = selection.modelId,
                thinkingLevel = selection.thinkingLevel,
                stopId = stopId
            )
    }
}

/**
 * Validation matching the desktop's stop/label rules and iOS `AidenAgentSliderStop`.
 * The wire models already enforce the contract; these helpers also let the settings and
 * controller layers refuse a malformed edit before any write.
 */
object AidenAgentSliderValidation {
    const val MINIMUM_STOPS = AidenAgentSlider.MIN_STOPS
    const val MAXIMUM_STOPS = AidenAgentSlider.MAX_STOPS
    const val MAXIMUM_LABEL_CODE_POINTS = 24
    private val STOP_ID = Regex("^[A-Za-z0-9_-]{1,64}$")

    fun isValidStopId(value: String): Boolean = STOP_ID.matches(value)

    /** Trimmed, 1 to 24 code points, and no control, separator or bidi-control characters. */
    fun isValidLabel(value: String): Boolean {
        if (value.trim() != value) return false
        val codePoints = value.codePointCount(0, value.length)
        if (codePoints !in 1..MAXIMUM_LABEL_CODE_POINTS) return false
        return value.codePoints().noneMatch { code ->
            code < 0x20 || code in 0x7F..0x9F || code == 0x2028 || code == 0x2029 ||
                code in 0x202A..0x202E || code in 0x2066..0x2069
        }
    }

    fun isValidStop(stop: AidenAgentSliderStop): Boolean {
        val hasModel = stop.providerId != null
        if (!isValidStopId(stop.id) || !isValidLabel(stop.label)) return false
        if (hasModel != (stop.modelId != null)) return false
        if (stop.providerId != null && (stop.providerId.isEmpty() || stop.providerId.length > 256)) return false
        if (stop.modelId != null && (stop.modelId.isEmpty() || stop.modelId.length > 512)) return false
        if (stop.availability != AidenAgentSliderAvailability.UNKNOWN &&
            hasModel != (stop.availability == AidenAgentSliderAvailability.READY)
        ) return false
        if (stop.thinkingLevel != null &&
            (stop.availability != AidenAgentSliderAvailability.READY ||
                stop.thinkingLevel !in AidenThinkingLevels.ALL)
        ) return false
        return true
    }

    fun isValidSlider(slider: AidenAgentSlider): Boolean {
        if (slider.stops.size !in MINIMUM_STOPS..MAXIMUM_STOPS) return false
        if (slider.stops.map { it.id }.toSet().size != slider.stops.size) return false
        if (slider.stops.none { it.id == slider.homeStopId }) return false
        return slider.stops.all(::isValidStop)
    }
}

/** What the Settings root row beside "Agent Slider" says. */
sealed interface AidenAgentSliderRowValue {
    /** The computer hasn't answered yet: the row shows a skeleton bar. */
    data object Loading : AidenAgentSliderRowValue

    /** The home stop's name ("Balanced"). */
    data class Home(val name: String) : AidenAgentSliderRowValue

    data object NotSetUp : AidenAgentSliderRowValue

    /** The computer's slider is newer than this build can read. */
    data object Unreadable : AidenAgentSliderRowValue

    /** The computer couldn't be asked. */
    data object Unavailable : AidenAgentSliderRowValue
}

/** The Agent Slider row's value: the home stop's name once the catalog arrives. */
fun aidenAgentSliderRowValue(
    catalog: AidenModelCatalog?,
    unreadable: Boolean = false,
    failed: Boolean = false
): AidenAgentSliderRowValue {
    if (catalog == null) return if (failed) AidenAgentSliderRowValue.Unavailable else AidenAgentSliderRowValue.Loading
    val slider = catalog.agentSlider
    if (slider == null) return if (unreadable) AidenAgentSliderRowValue.Unreadable else AidenAgentSliderRowValue.NotSetUp
    if (slider.stops.isEmpty()) return AidenAgentSliderRowValue.NotSetUp
    val home = AidenAgentSliderResolver.homeStopIndex(slider)
    val index = home.coerceIn(0, slider.stops.lastIndex)
    return AidenAgentSliderRowValue.Home(slider.stops[index].label)
}
