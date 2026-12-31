package sbtbiswas.AidenOnTheGo.features.workspaces

import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasProgressBarRangeInfo
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import org.junit.Assert.assertEquals
import sbtbiswas.AidenOnTheGo.models.AidenGitCapability
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import org.junit.After
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import sbtbiswas.AidenOnTheGo.auth.InMemoryAidenSecureStore
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.models.AidenGitFile
import sbtbiswas.AidenOnTheGo.models.AidenGitFileStatus
import sbtbiswas.AidenOnTheGo.models.AidenGitOperationStatus
import sbtbiswas.AidenOnTheGo.models.AidenGitResult
import sbtbiswas.AidenOnTheGo.models.AidenGitReview
import sbtbiswas.AidenOnTheGo.models.AidenPairingExchange
import sbtbiswas.AidenOnTheGo.persistence.AidenInstallationStore
import sbtbiswas.AidenOnTheGo.persistence.AidenReadSnapshotKeys
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import java.io.File

/** Git review renders the last saved review of a Workspace before the desktop answers. */
@RunWith(AndroidJUnit4::class)
class AidenGitWarmCacheUiTest {
    @get:Rule
    val compose = createComposeRule()

    private lateinit var storage: File
    private lateinit var coordinator: AidenRemoteCoordinator

    @Before
    fun setUp() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        storage = File(context.cacheDir, "git-warm-${System.nanoTime()}").apply { mkdirs() }
        val installations = AidenInstallationStore(storage, InMemoryAidenSecureStore())
        installations.addInstallation(
            AidenPairingExchange(
                instanceId = "mac-1",
                deviceId = "device-1",
                endpoint = "https://mac-1.test/api/aiden/v1",
                serverSpkiSha256 = "sha256/mac-1",
                credential = "secret",
                capabilities = listOf(AidenRemoteCapability.CHAT_READ)
            ),
            trust = null
        )
        // The coordinator never activates a client, so nothing reaches a network.
        coordinator = AidenRemoteCoordinator(
            installationStore = installations,
            storageDir = storage,
            scope = CoroutineScope(Dispatchers.Unconfined + Job().apply { cancel() })
        )
    }

    @After
    fun tearDown() {
        storage.deleteRecursively()
    }

    @Test
    fun aDeniedCommitShowsTheHostReasonAndCannotBeTapped() {
        var taps = 0
        compose.setContent {
            AidenTheme {
                AidenGitCommitAction(commitReview(false), true, false, null) { taps += 1 }
            }
        }
        compose.onNodeWithText("A file could not be shown.").assertIsDisplayed()
        compose.onNodeWithText("Commit Changes (1 file)").assertIsNotEnabled().performClick()
        assertEquals(0, taps)
    }

    @Test
    fun anAllowedFreshCommitCanBeTapped() {
        var taps = 0
        compose.setContent {
            AidenTheme {
                AidenGitCommitAction(commitReview(true), true, false, null) { taps += 1 }
            }
        }
        compose.onNodeWithText("A file could not be shown.").assertDoesNotExist()
        compose.onNodeWithText("Commit Changes (1 file)").assertIsEnabled().performClick()
        assertEquals(1, taps)
    }

    @Test
    fun hiddenChangesAreNotShownAsCleanAndSayWhyCommitIsUnavailable() {
        compose.setContent {
            AidenTheme {
                AidenGitEmptyReview(
                    review = AidenGitReview(branch = "main", uncommitted = 2, files = emptyList()),
                    capability = AidenGitCapability(false, "A file could not be shown.")
                )
            }
        }
        compose.onNodeWithText("Working tree is clean").assertDoesNotExist()
        compose.onNodeWithText("2 changes hidden").assertIsDisplayed()
        compose.onNodeWithText("Commit is unavailable because these changes are hidden. A file could not be shown.").assertIsDisplayed()
    }

    @Test
    fun aReviewWithNoChangesIsClean() {
        compose.setContent {
            AidenTheme {
                AidenGitEmptyReview(
                    review = AidenGitReview(branch = "main", uncommitted = 0, files = emptyList()),
                    capability = AidenGitCapability(true)
                )
            }
        }
        compose.onNodeWithText("Working tree is clean").assertIsDisplayed()
        compose.onNodeWithText("Commit is unavailable", substring = true).assertDoesNotExist()
    }

    private fun commitReview(allowed: Boolean) = AidenGitResult(
        operationId = "review-1", status = AidenGitOperationStatus.SNAPSHOT, snapshotId = "snapshot-1",
        capability = AidenGitCapability(allowed, if (allowed) null else "A file could not be shown."),
        review = AidenGitReview(branch = "main", uncommitted = 2, files = listOf(
            AidenGitFile(id = "visible", displayPath = "README.md", status = AidenGitFileStatus.MODIFIED)
        ))
    )

    @Test
    fun aSavedReviewRendersAtOnceAndHoldsSnapshotActionsUntilItIsFresh() {
        coordinator.readSnapshotCache.store(
            "mac-1",
            AidenReadSnapshotKeys.gitReview("workspace-1"),
            AidenGitResult(
                operationId = "op-1",
                status = AidenGitOperationStatus.SNAPSHOT,
                snapshotId = "snapshot-stale",
                capability = AidenGitCapability(allowed = true),
                review = AidenGitReview(
                    branch = "release",
                    uncommitted = 1,
                    files = listOf(AidenGitFile(id = "file-1", displayPath = "src/App.kt", status = AidenGitFileStatus.MODIFIED))
                )
            ),
            AidenGitResult.serializer()
        )

        compose.setContent {
            AidenTheme {
                AidenGitScreen(workspaceId = "workspace-1", coordinator = coordinator, onNavigateBack = {})
            }
        }

        compose.onNodeWithText("Branch: release").assertIsDisplayed()
        compose.onNodeWithText("App.kt").assertIsDisplayed()
        compose.onNodeWithText("· src").assertIsDisplayed()
        compose.onNodeWithContentDescription("Loading changes").assertDoesNotExist()
        compose.onNode(hasProgressBarRangeInfo(ProgressBarRangeInfo.Indeterminate)).assertDoesNotExist()
        // The saved snapshot id may be stale, so a commit cannot be sent from it.
        compose.onNodeWithText("Commit Changes (1 file)").assertIsNotEnabled()
    }

    @Test
    fun aWorkspaceWithNoSavedReviewWhileDisconnectedSaysSo() {
        compose.setContent {
            AidenTheme {
                AidenGitScreen(workspaceId = "workspace-unseen", coordinator = coordinator, onNavigateBack = {})
            }
        }

        compose.onNodeWithText("Changes unavailable").assertIsDisplayed()
        compose.onNodeWithContentDescription("Loading changes").assertDoesNotExist()
    }
}
