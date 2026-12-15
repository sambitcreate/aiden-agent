package sbtbiswas.AidenOnTheGo

import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import sbtbiswas.AidenOnTheGo.auth.InMemoryAidenSecureStore
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.models.AidenPairingExchange
import sbtbiswas.AidenOnTheGo.persistence.AidenInstallationStore
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability

class AidenInstallationStoreTest {
    @get:Rule
    val tempFolder = TemporaryFolder()

    @Test
    fun testAddAndRemoveInstallation() {
        val secureStore = InMemoryAidenSecureStore()
        val store = AidenInstallationStore(tempFolder.root, secureStore)

        val exchange = AidenPairingExchange(
            instanceId = "inst_123",
            deviceId = "dev_123",
            endpoint = "https://aiden.test/api/aiden/v1",
            serverSpkiSha256 = "sha256/test",
            credential = "secret_credential",
            capabilities = listOf(AidenRemoteCapability.CHAT_READ, AidenRemoteCapability.BOT_READ),
            displayName = "Sambit's MacBook"
        )

        val installation = store.addInstallation(exchange, null)
        assertEquals("inst_123", installation.instanceId)
        assertEquals("Sambit's MacBook", installation.name)
        assertEquals("secret_credential", secureStore.getCredential(installation.credentialScope))
        assertEquals(1, store.installations.value.size)
        assertEquals("inst_123", store.activeInstallationId.value)

        // Verify capability negotiation
        assertTrue(installation.isBotsEligible)
        assertFalse(installation.canWriteBots) // did not have bot:write

        // Remove installation
        store.removeInstallation("inst_123")
        assertEquals(0, store.installations.value.size)
        assertNull(secureStore.getCredential(installation.credentialScope))
        assertNull(store.activeInstallationId.value)
    }

    @Test
    fun testMultipleInstallationsAndActiveSwitching() {
        val secureStore = InMemoryAidenSecureStore()
        val store = AidenInstallationStore(tempFolder.root, secureStore)

        val exchange1 = AidenPairingExchange(
            instanceId = "inst_1",
            deviceId = "dev_1",
            endpoint = "https://aiden-1.test/api/aiden/v1",
            serverSpkiSha256 = "sha256/test1",
            credential = "cred_1",
            capabilities = listOf(AidenRemoteCapability.CHAT_READ, AidenRemoteCapability.BOT_READ, AidenRemoteCapability.BOT_WRITE),
            displayName = "Mac Mini"
        )
        val exchange2 = AidenPairingExchange(
            instanceId = "inst_2",
            deviceId = "dev_2",
            endpoint = "https://aiden-2.test/api/aiden/v1",
            serverSpkiSha256 = "sha256/test2",
            credential = "cred_2",
            capabilities = listOf(AidenRemoteCapability.CHAT_READ, AidenRemoteCapability.WORKSPACE_READ, AidenRemoteCapability.WORKSPACE_MANAGE),
            displayName = "Mac Studio"
        )

        val inst1 = store.addInstallation(exchange1, null)
        assertEquals("inst_1", store.activeInstallationId.value)
        assertTrue(inst1.canWriteBots)

        val inst2 = store.addInstallation(exchange2, null)
        assertEquals("inst_2", store.activeInstallationId.value)
        assertTrue(inst2.deviceCapabilities.contains(AidenRemoteCapability.WORKSPACE_MANAGE))
        assertFalse(inst2.isBotsEligible) // No bot:read capability

        assertEquals(2, store.installations.value.size)

        // Switch active installation
        store.setActiveInstallation("inst_1")
        assertEquals("inst_1", store.activeInstallationId.value)
        assertEquals("inst_1", store.activeInstallation?.instanceId)

        // Reload store from disk
        val reloadedStore = AidenInstallationStore(tempFolder.root, secureStore)
        assertEquals(2, reloadedStore.installations.value.size)
        assertEquals("inst_1", reloadedStore.activeInstallationId.value)
    }

    private fun pairedStore(
        capabilities: List<AidenRemoteCapability>
    ): Pair<AidenInstallationStore, sbtbiswas.AidenOnTheGo.models.AidenInstallation> {
        val store = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
        val installation = store.addInstallation(
            AidenPairingExchange(
                instanceId = "inst_caps",
                deviceId = "dev_caps",
                endpoint = "https://aiden.test/api/aiden/v1",
                serverSpkiSha256 = "sha256/test",
                credential = "secret_credential",
                capabilities = capabilities,
                displayName = "Mac"
            ),
            null
        )
        return store to installation
    }

    @Test
    fun testServerRefreshNarrowsWithdrawnDeviceGrants() {
        val (store, installation) = pairedStore(
            listOf(
                AidenRemoteCapability.CHAT_READ,
                AidenRemoteCapability.TASKS_READ,
                AidenRemoteCapability.AGENTS_READ
            )
        )
        assertTrue(installation.hasNegotiatedAccess(AidenRemoteCapability.TASKS_READ))

        // The server withdraws tasks:read on refresh. The stored model must
        // narrow instead of breaking the serverCapabilities superset
        // invariant — the pairing stays connected with progress hidden.
        store.updateServerCapabilities(
            instanceId = installation.instanceId,
            serverCapabilities = listOf(
                AidenRemoteCapability.SERVER_READ,
                AidenRemoteCapability.CHAT_READ
            ),
            serverName = "Mac",
            deviceCapabilities = listOf(
                AidenRemoteCapability.SERVER_READ,
                AidenRemoteCapability.CHAT_READ
            )
        )

        val narrowed = store.installations.value.single { it.instanceId == installation.instanceId }
        assertEquals(
            listOf(AidenRemoteCapability.CHAT_READ),
            narrowed.deviceCapabilities
        )
        assertFalse(narrowed.hasNegotiatedAccess(AidenRemoteCapability.TASKS_READ))
        assertFalse(narrowed.hasNegotiatedAccess(AidenRemoteCapability.AGENTS_READ))
    }

    @Test
    fun testNegotiatedCapabilitiesMustPreserveNonProgressGrants() {
        val (store, installation) = pairedStore(
            listOf(AidenRemoteCapability.CHAT_READ, AidenRemoteCapability.BOT_READ)
        )
        store.updateServerCapabilities(
            instanceId = installation.instanceId,
            serverCapabilities = listOf(
                AidenRemoteCapability.CHAT_READ,
                AidenRemoteCapability.BOT_READ,
                AidenRemoteCapability.TASKS_READ
            ),
            serverName = null,
            deviceCapabilities = listOf(
                AidenRemoteCapability.CHAT_READ,
                AidenRemoteCapability.BOT_READ
            )
        )

        // A contract-invalid response that silently drops bot:read must not
        // be persisted.
        store.updateDeviceCapabilities(
            installation.instanceId,
            listOf(AidenRemoteCapability.CHAT_READ, AidenRemoteCapability.TASKS_READ)
        )
        val unchanged = store.installations.value.single { it.instanceId == installation.instanceId }
        assertTrue(unchanged.deviceCapabilities.contains(AidenRemoteCapability.BOT_READ))
        assertFalse(unchanged.deviceCapabilities.contains(AidenRemoteCapability.TASKS_READ))

        // A response that widens non-progress authority is equally invalid.
        store.updateDeviceCapabilities(
            installation.instanceId,
            listOf(
                AidenRemoteCapability.CHAT_READ,
                AidenRemoteCapability.BOT_READ,
                AidenRemoteCapability.BOT_WRITE,
                AidenRemoteCapability.TASKS_READ
            )
        )
        val stillUnchanged = store.installations.value.single { it.instanceId == installation.instanceId }
        assertFalse(stillUnchanged.deviceCapabilities.contains(AidenRemoteCapability.BOT_WRITE))

        // A valid response that only adds a progress grant persists.
        store.updateDeviceCapabilities(
            installation.instanceId,
            listOf(
                AidenRemoteCapability.CHAT_READ,
                AidenRemoteCapability.BOT_READ,
                AidenRemoteCapability.TASKS_READ
            )
        )
        val updated = store.installations.value.single { it.instanceId == installation.instanceId }
        assertTrue(updated.deviceCapabilities.contains(AidenRemoteCapability.TASKS_READ))
        assertTrue(updated.hasNegotiatedAccess(AidenRemoteCapability.TASKS_READ))
    }

    @Test
    fun testNegotiatedSkillsInvokeGrantPersists() {
        val (store, installation) = pairedStore(
            listOf(AidenRemoteCapability.CHAT_READ, AidenRemoteCapability.BOT_READ)
        )
        store.updateServerCapabilities(
            instanceId = installation.instanceId,
            serverCapabilities = listOf(
                AidenRemoteCapability.CHAT_READ,
                AidenRemoteCapability.BOT_READ,
                AidenRemoteCapability.SKILLS_INVOKE
            ),
            serverName = null,
            deviceCapabilities = listOf(
                AidenRemoteCapability.CHAT_READ,
                AidenRemoteCapability.BOT_READ
            )
        )

        // Negotiation adding skills:invoke is a progress-only change and must
        // persist; otherwise the palette stays hidden until renegotiation.
        store.updateDeviceCapabilities(
            installation.instanceId,
            listOf(
                AidenRemoteCapability.CHAT_READ,
                AidenRemoteCapability.BOT_READ,
                AidenRemoteCapability.SKILLS_INVOKE
            )
        )
        val updated = store.installations.value.single { it.instanceId == installation.instanceId }
        assertTrue(updated.deviceCapabilities.contains(AidenRemoteCapability.SKILLS_INVOKE))
        assertTrue(updated.hasNegotiatedAccess(AidenRemoteCapability.SKILLS_INVOKE))

        // The grant survives a store reload.
        val reloaded = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
        val persisted = reloaded.installations.value.single { it.instanceId == installation.instanceId }
        assertTrue(persisted.hasNegotiatedAccess(AidenRemoteCapability.SKILLS_INVOKE))
    }

    @Test
    fun testUpdateNegotiatedCapabilitiesUpdatesAtomicallyAndPersistsOffCallerThread() = kotlinx.coroutines.runBlocking {
        val callerThreadName = Thread.currentThread().name
        val persistenceThreadNames = mutableListOf<String>()
        val executor = java.util.concurrent.Executors.newSingleThreadExecutor { runnable ->
            Thread(runnable, "test-installation-store-io")
        }
        val ioDispatcher = executor.asCoroutineDispatcher()
        try {
            val secureStore = InMemoryAidenSecureStore()
            val store = AidenInstallationStore(
                storageDir = tempFolder.root,
                secureStore = secureStore,
                persistenceDispatcher = object : kotlinx.coroutines.CoroutineDispatcher() {
                    override fun dispatch(context: kotlin.coroutines.CoroutineContext, block: Runnable) {
                        ioDispatcher.dispatch(context) {
                            persistenceThreadNames.add(Thread.currentThread().name)
                            block.run()
                        }
                    }
                }
            )
            val base = listOf(AidenRemoteCapability.SERVER_READ, AidenRemoteCapability.CHAT_READ, AidenRemoteCapability.BOT_READ)
            val installation = store.addInstallation(
                AidenPairingExchange(
                    instanceId = "inst_atomic",
                    deviceId = "dev_atomic",
                    endpoint = "https://aiden.test/api/aiden/v1",
                    serverSpkiSha256 = "sha256/atomic",
                    credential = "secret_atomic",
                    capabilities = base,
                    displayName = "Atomic Mac"
                ),
                null
            )
            val negotiated = base + listOf(
                AidenRemoteCapability.TASKS_READ,
                AidenRemoteCapability.AGENTS_WORKTREES,
                AidenRemoteCapability.INBOX_EVENTS,
                AidenRemoteCapability.RUNS_PROMPT_SNAPSHOT
            )

            val saved = store.updateNegotiatedCapabilities(
                instanceId = installation.instanceId,
                serverCapabilities = negotiated,
                serverName = "Atomic Mac Updated",
                deviceCapabilities = negotiated,
                negotiatedCapabilities = negotiated,
                serverFeatures = listOf("chat-tasks-v1")
            )
            assertTrue(saved)
            assertEquals(1, persistenceThreadNames.size)
            assertNotEquals(callerThreadName, persistenceThreadNames.single())
            assertEquals("test-installation-store-io", persistenceThreadNames.single())

            val updated = store.installations.value.single { it.instanceId == installation.instanceId }
            assertEquals("Atomic Mac Updated", updated.name)
            assertEquals(negotiated, updated.deviceCapabilities)
            assertEquals(negotiated, updated.serverCapabilities)
            assertTrue(updated.hasNegotiatedAccess(AidenRemoteCapability.INBOX_EVENTS))
            assertTrue(updated.hasNegotiatedAccess(AidenRemoteCapability.RUNS_PROMPT_SNAPSHOT))

            // Reload from disk verifies atomic rename wrote valid JSON with no leftover .tmp files.
            val reloaded = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
            val persisted = reloaded.installations.value.single { it.instanceId == installation.instanceId }
            assertEquals(negotiated, persisted.deviceCapabilities)
            assertTrue(tempFolder.root.listFiles()?.none { it.name.endsWith(".tmp") } == true)

            // Rejects widening non-negotiable capability (bot:write) while still applying narrowing-only metadata.
            val rejected = store.updateNegotiatedCapabilities(
                instanceId = installation.instanceId,
                serverCapabilities = negotiated + AidenRemoteCapability.BOT_WRITE,
                serverName = "Should Not Persist",
                deviceCapabilities = negotiated + AidenRemoteCapability.BOT_WRITE,
                negotiatedCapabilities = negotiated + AidenRemoteCapability.BOT_WRITE
            )
            assertFalse(rejected)
            val afterReject = store.installations.value.single { it.instanceId == installation.instanceId }
            assertFalse(afterReject.deviceCapabilities.contains(AidenRemoteCapability.BOT_WRITE))
            assertEquals("Atomic Mac Updated", afterReject.name)
            assertEquals(negotiated, afterReject.serverCapabilities)
        } finally {
            ioDispatcher.close()
        }
    }

    @Test
    fun testDelayedIoWriteTakesSnapshotUnderLockAndKeepsNewerState() = kotlinx.coroutines.runBlocking {
        val ioThread = java.util.concurrent.atomic.AtomicReference<Thread?>()
        val ioDispatcher = java.util.concurrent.Executors.newSingleThreadExecutor { runnable ->
            Thread(runnable, "test-delayed-io").also { ioThread.set(it) }
        }.asCoroutineDispatcher()
        try {
            val store = AidenInstallationStore(
                storageDir = tempFolder.root,
                secureStore = InMemoryAidenSecureStore(),
                persistenceDispatcher = ioDispatcher
            )
            val first = store.addInstallation(
                AidenPairingExchange(
                    instanceId = "inst_first",
                    deviceId = "dev_first",
                    endpoint = "https://aiden.test/api/aiden/v1",
                    serverSpkiSha256 = "sha256/first",
                    credential = "secret_first",
                    capabilities = listOf(AidenRemoteCapability.SERVER_READ)
                ),
                null
            )
            val second = store.addInstallation(
                AidenPairingExchange(
                    instanceId = "inst_second",
                    deviceId = "dev_second",
                    endpoint = "https://aiden.test/api/aiden/v1",
                    serverSpkiSha256 = "sha256/second",
                    credential = "secret_second",
                    capabilities = listOf(AidenRemoteCapability.SERVER_READ)
                ),
                null
            )
            store.setActiveInstallation(first.id)

            // Hold the store's disk-write monitor so the queued IO write blocks.
            val lockField = AidenInstallationStore::class.java.getDeclaredField("diskWriteLock")
            lockField.isAccessible = true
            val lock: Any = requireNotNull(lockField.get(store))
            val holding = java.util.concurrent.CountDownLatch(1)
            val release = java.util.concurrent.CountDownLatch(1)
            val holder = Thread {
                synchronized(lock) {
                    holding.countDown()
                    release.await()
                }
            }
            holder.start()
            assertTrue(holding.await(2, java.util.concurrent.TimeUnit.SECONDS))

            val pending = launch(kotlinx.coroutines.Dispatchers.Default) {
                store.updateServerCapabilitiesAsync(
                    instanceId = first.instanceId,
                    serverCapabilities = listOf(AidenRemoteCapability.SERVER_READ),
                    serverName = "Queued Update",
                    deviceCapabilities = listOf(AidenRemoteCapability.SERVER_READ)
                )
            }
            // Wait until the IO lane reaches the held disk-write monitor.
            val deadline = System.currentTimeMillis() + 3_000
            while (System.currentTimeMillis() < deadline) {
                val thread = ioThread.get()
                if (thread != null && thread.state == Thread.State.BLOCKED) break
                delay(10)
            }

            // A newer state (active installation switched) is in memory while the old
            // write is delayed; the delayed write must persist this newer snapshot.
            @Suppress("UNCHECKED_CAST")
            val installationsFlow = AidenInstallationStore::class.java
                .getDeclaredField("_installations").apply { isAccessible = true }
                .get(store) as kotlinx.coroutines.flow.MutableStateFlow<List<AidenInstallation>>
            @Suppress("UNCHECKED_CAST")
            val activeFlow = AidenInstallationStore::class.java
                .getDeclaredField("_activeInstallationId").apply { isAccessible = true }
                .get(store) as kotlinx.coroutines.flow.MutableStateFlow<String?>
            installationsFlow.value = installationsFlow.value.map {
                if (it.id == first.id) it.copy(name = "Newer State") else it
            }
            activeFlow.value = second.id

            release.countDown()
            holder.join(2_000)
            pending.join()

            val persisted = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
            assertEquals("Delayed write must not pair a stale active id", second.id, persisted.activeInstallationId.value)
            assertEquals(
                "Delayed write must capture the newer installation list under the lock",
                "Newer State",
                persisted.installations.value.single { it.id == first.id }.name
            )
        } finally {
            ioDispatcher.close()
        }
    }
}
