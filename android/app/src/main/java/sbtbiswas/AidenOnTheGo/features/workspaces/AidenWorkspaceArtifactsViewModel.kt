package sbtbiswas.AidenOnTheGo.features.workspaces

import java.io.IOException
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import sbtbiswas.AidenOnTheGo.models.AidenServerHost
import sbtbiswas.AidenOnTheGo.models.AidenVisualDocumentScheme
import sbtbiswas.AidenOnTheGo.models.AidenWorkspaceArtifactList
import sbtbiswas.AidenOnTheGo.models.AidenWorkspaceArtifactSummary
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException

/** A workspace's saved pages on its computer (contract revision 71). */
interface AidenWorkspaceArtifactsTransport {
    suspend fun workspaceArtifacts(workspaceId: String): AidenWorkspaceArtifactList

    suspend fun workspaceArtifactDocument(
        workspaceId: String,
        artifactId: String,
        scheme: AidenVisualDocumentScheme,
        theme: String
    ): String
}

class AidenRemoteClientWorkspaceArtifacts(
    private val client: AidenRemoteClient
) : AidenWorkspaceArtifactsTransport {
    override suspend fun workspaceArtifacts(workspaceId: String): AidenWorkspaceArtifactList =
        client.workspaceArtifacts(workspaceId)

    override suspend fun workspaceArtifactDocument(
        workspaceId: String,
        artifactId: String,
        scheme: AidenVisualDocumentScheme,
        theme: String
    ): String = client.workspaceArtifactDocument(workspaceId, artifactId, scheme, theme)
}

/** Whether the computer can be asked for this workspace's pages, worked out before any request. */
sealed interface AidenWorkspaceArtifactsRoute {
    data object Ask : AidenWorkspaceArtifactsRoute
    data object Offline : AidenWorkspaceArtifactsRoute
    data class Unavailable(val reason: String) : AidenWorkspaceArtifactsRoute
}

sealed interface AidenWorkspaceArtifactsPhase {
    /** Nothing read yet: skeleton rows. */
    data object Loading : AidenWorkspaceArtifactsPhase

    /** The list, which may be empty. */
    data object Loaded : AidenWorkspaceArtifactsPhase

    /** This computer keeps no pages to show; the text says why. */
    data class Unavailable(val reason: String) : AidenWorkspaceArtifactsPhase

    /** The read failed and nothing is on screen; the text says why. */
    data class Failed(val reason: String) : AidenWorkspaceArtifactsPhase
}

/** What the viewer shows after one document attempt. */
sealed interface AidenWorkspaceArtifactDocumentLoad {
    data class Live(val html: String) : AidenWorkspaceArtifactDocumentLoad
    data class Cached(val html: String) : AidenWorkspaceArtifactDocumentLoad
    data class Failed(val message: String) : AidenWorkspaceArtifactDocumentLoad
}

data class AidenWorkspaceArtifactsState(
    val phase: AidenWorkspaceArtifactsPhase = AidenWorkspaceArtifactsPhase.Loading,
    val artifacts: List<AidenWorkspaceArtifactSummary> = emptyList(),
    /** The workspace holds more pages than the computer listed. */
    val truncated: Boolean = false,
    /** A refresh failed while the last list stays on screen. */
    val refreshFailure: String? = null
)

/**
 * The Artifacts page a workspace's tile opens (concept 16): the pages Aiden
 * saved in the workspace, newest first, each opening as a read-only snapshot
 * in the sandboxed viewer.
 */
class AidenWorkspaceArtifactsViewModel(val workspaceId: String) {
    private val _state = MutableStateFlow(AidenWorkspaceArtifactsState())
    val state: StateFlow<AidenWorkspaceArtifactsState> = _state.asStateFlow()

    val current: AidenWorkspaceArtifactsState get() = _state.value

    /** Bumped by each read, so an older read's answer can't replace a newer one. */
    private var loadGeneration = 0

    /**
     * The last page drawn for each artifact and appearance, shown when the
     * computer can't be reached. Memory only, and only for this page.
     */
    private val lastDocuments = LinkedHashMap<String, String>()

    /** Reads the list. Null transport means [route] said not to ask. */
    suspend fun load(
        route: AidenWorkspaceArtifactsRoute,
        transport: AidenWorkspaceArtifactsTransport?
    ) {
        val generation = beginLoad()
        when (route) {
            is AidenWorkspaceArtifactsRoute.Unavailable -> {
                settleUnavailable(generation, route.reason)
                return
            }
            AidenWorkspaceArtifactsRoute.Offline -> {
                settleFailure(generation, OFFLINE)
                return
            }
            AidenWorkspaceArtifactsRoute.Ask -> Unit
        }
        if (transport == null) {
            settleFailure(generation, OFFLINE)
            return
        }
        // With no list on screen, a read shows skeletons, even over an earlier
        // failure that a reconnect has made stale.
        showLoadingIfCurrent(generation)
        try {
            val list = transport.workspaceArtifacts(workspaceId)
            publishLoaded(generation, list)
        } catch (error: CancellationException) {
            throw error
        } catch (error: Throwable) {
            when {
                isMissing(error) -> settleUnavailable(generation, NOT_ON_THIS_COMPUTER)
                isOffline(error) -> settleFailure(generation, OFFLINE)
                else -> settleFailure(generation, COULD_NOT_LOAD)
            }
        }
    }

    /** One page for the viewer, drawn for the phone's look. */
    suspend fun document(
        artifact: AidenWorkspaceArtifactSummary,
        scheme: AidenVisualDocumentScheme,
        theme: String,
        transport: AidenWorkspaceArtifactsTransport?
    ): AidenWorkspaceArtifactDocumentLoad {
        val key = documentKey(artifact.id, scheme, theme)
        if (transport == null) {
            val cached = cachedDocument(key)
            return if (cached != null) {
                AidenWorkspaceArtifactDocumentLoad.Cached(cached)
            } else {
                AidenWorkspaceArtifactDocumentLoad.Failed(OFFLINE)
            }
        }
        return try {
            val html = transport.workspaceArtifactDocument(workspaceId, artifact.id, scheme, theme)
            storeDocument(key, html)
            AidenWorkspaceArtifactDocumentLoad.Live(html)
        } catch (error: CancellationException) {
            throw error
        } catch (error: Throwable) {
            if (fallsBackToCache(error)) {
                val cached = cachedDocument(key)
                if (cached != null) return AidenWorkspaceArtifactDocumentLoad.Cached(cached)
            }
            AidenWorkspaceArtifactDocumentLoad.Failed(documentFailureMessage(error))
        }
    }

    @Synchronized
    private fun beginLoad(): Int {
        loadGeneration += 1
        return loadGeneration
    }

    @Synchronized
    private fun showLoadingIfCurrent(generation: Int) {
        if (generation != loadGeneration) return
        if (_state.value.phase != AidenWorkspaceArtifactsPhase.Loaded) {
            _state.update { it.copy(phase = AidenWorkspaceArtifactsPhase.Loading) }
        }
    }

    @Synchronized
    private fun publishLoaded(generation: Int, list: AidenWorkspaceArtifactList) {
        if (generation != loadGeneration) return
        _state.value = AidenWorkspaceArtifactsState(
            phase = AidenWorkspaceArtifactsPhase.Loaded,
            artifacts = list.artifacts.sortedByDescending { it.updatedAt },
            truncated = list.truncated,
            refreshFailure = null
        )
    }

    @Synchronized
    private fun settleUnavailable(generation: Int, reason: String) {
        if (generation != loadGeneration) return
        _state.value = AidenWorkspaceArtifactsState(
            phase = AidenWorkspaceArtifactsPhase.Unavailable(reason),
            artifacts = emptyList(),
            truncated = false,
            refreshFailure = null
        )
    }

    /** A failed refresh keeps the list on screen and says so under it. */
    @Synchronized
    private fun settleFailure(generation: Int, reason: String) {
        if (generation != loadGeneration) return
        val state = _state.value
        if (state.phase == AidenWorkspaceArtifactsPhase.Loaded) {
            _state.value = state.copy(refreshFailure = reason)
        } else {
            _state.value = state.copy(phase = AidenWorkspaceArtifactsPhase.Failed(reason))
        }
    }

    @Synchronized
    private fun cachedDocument(key: String): String? = lastDocuments[key]

    @Synchronized
    private fun storeDocument(key: String, html: String) {
        if (lastDocuments.size >= MAX_CACHED_DOCUMENTS) lastDocuments.clear()
        lastDocuments[key] = html
    }

    private fun documentKey(artifactId: String, scheme: AidenVisualDocumentScheme, theme: String): String =
        "$artifactId|${scheme.wire}|$theme"

    companion object {
        const val MAX_CACHED_DOCUMENTS = 8

        const val NOT_ON_THIS_COMPUTER =
            "This computer keeps no pages. Pages appear here for workspaces on a Mac or Linux desktop running Aiden."
        const val NEEDS_NEWER_AIDEN =
            "Update Aiden on this computer to see this workspace's pages here."
        const val NO_ACCESS =
            "This phone can't read this workspace's pages. Pair it again to allow."
        const val OFFLINE =
            "Connect to this computer to see this workspace's pages."
        const val COULD_NOT_LOAD =
            "Couldn't load this workspace's pages. Pull to try again."

        const val DOCUMENT_UNREACHABLE =
            "Can't reach your computer. Check the connection and try again."
        const val DOCUMENT_MISSING =
            "This page can't be opened on the phone. It may have been removed, or this computer can't draw pages for the phone yet."
        const val DOCUMENT_UNAVAILABLE =
            "This page can't be opened right now."
        const val DOCUMENT_FAILED =
            "Aiden Agent couldn't open this page."

        /**
         * Whether to ask [host] for pages. A host older than revision 71 says
         * nothing about itself and has no route; `aiden serve` keeps none.
         */
        fun route(
            host: AidenServerHost?,
            isOnline: Boolean,
            canReadWorkspaces: Boolean
        ): AidenWorkspaceArtifactsRoute {
            if (!isOnline) return AidenWorkspaceArtifactsRoute.Offline
            if (host == null) return AidenWorkspaceArtifactsRoute.Unavailable(NEEDS_NEWER_AIDEN)
            if (host.isHeadlessServer) return AidenWorkspaceArtifactsRoute.Unavailable(NOT_ON_THIS_COMPUTER)
            if (!canReadWorkspaces) return AidenWorkspaceArtifactsRoute.Unavailable(NO_ACCESS)
            return AidenWorkspaceArtifactsRoute.Ask
        }

        fun documentFailureMessage(error: Throwable): String = when {
            isOffline(error) -> DOCUMENT_UNREACHABLE
            isMissing(error) -> DOCUMENT_MISSING
            error is AidenRemoteClientException.MissingCredential ||
                error is AidenRemoteClientException.InstallationChanged -> DOCUMENT_UNAVAILABLE
            else -> DOCUMENT_FAILED
        }

        /** A cached copy stands in only when the computer could not be reached or failed transiently. */
        fun fallsBackToCache(error: Throwable): Boolean = when {
            isOffline(error) -> true
            error is AidenRemoteClientException.Server -> error.statusCode >= 500
            error is AidenRemoteClientException.UnexpectedStatus -> error.statusCode >= 500
            else -> false
        }

        fun isMissing(error: Throwable): Boolean = when (error) {
            is AidenRemoteClientException.Server -> error.statusCode == 404
            is AidenRemoteClientException.UnexpectedStatus -> error.statusCode == 404
            else -> false
        }

        fun isOffline(error: Throwable): Boolean =
            error is IOException || error is AidenRemoteClientException.Disconnected
    }
}
