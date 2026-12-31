package sbtbiswas.AidenOnTheGo.notifications

import android.app.ForegroundServiceStartNotAllowedException
import android.app.Notification
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import androidx.annotation.RequiresApi
import androidx.core.content.ContextCompat
import sbtbiswas.AidenOnTheGo.AidenOnTheGoApp

/**
 * Coordinates `startForegroundService()` and `stopService()` so a rapid run
 * completion right after `startForegroundService()` never stops the service
 * before `onStartCommand` fulfills Android's `startForeground()` contract.
 */
internal class AidenActiveRunServiceCoordinator {
    private val lock = Any()
    private var pendingStartCount = 0
    private var stopPending = false
    private var isForeground = false

    fun beginStart() {
        synchronized(lock) {
            pendingStartCount += 1
            stopPending = false
        }
    }

    fun onStartFailed() {
        synchronized(lock) {
            if (pendingStartCount > 0) pendingStartCount -= 1
            if (pendingStartCount == 0) stopPending = false
        }
    }

    /**
     * Returns `true` when the caller may call `context.stopService()` immediately.
     * When a `startForegroundService()` call is still pending delivery to
     * `onStartCommand()`, returns `false` and marks the stop to execute right
     * after `startForeground()` completes.
     */
    fun requestStop(): Boolean = synchronized(lock) {
        if (pendingStartCount > 0) {
            stopPending = true
            false
        } else {
            stopPending = false
            true
        }
    }

    fun hasPendingForegroundStart(): Boolean = synchronized(lock) {
        pendingStartCount > 0
    }

    /**
     * Called inside `onStartCommand()` AFTER `startForeground()` succeeds.
     * Returns `true` when the service should immediately tear down foreground
     * state and stop itself.
     */
    fun onStartCommandHandled(isStopIntent: Boolean): Boolean = synchronized(lock) {
        isForeground = true
        if (pendingStartCount > 0) pendingStartCount -= 1
        if (isStopIntent) stopPending = true
        val shouldStop = stopPending && pendingStartCount == 0
        if (shouldStop) {
            stopPending = false
            isForeground = false
        }
        shouldStop
    }

    fun onForegroundStartFailed() {
        synchronized(lock) {
            isForeground = false
            if (pendingStartCount > 0) pendingStartCount -= 1
            if (pendingStartCount == 0) stopPending = false
        }
    }

    fun onDestroyed() {
        synchronized(lock) {
            isForeground = false
        }
    }

    fun resetForTest() {
        synchronized(lock) {
            pendingStartCount = 0
            stopPending = false
            isForeground = false
        }
    }
}

/**
 * Foreground service that keeps the calm ongoing run notification alive while
 * active runs are being monitored. Starting or updating it from the background
 * without foreground privileges is declined silently instead of crashing.
 */
class AidenActiveRunService : Service() {
    private val liveNotificationManager by lazy {
        (applicationContext as? AidenOnTheGoApp)?.container?.liveNotificationManager
            ?: AidenRemoteLiveNotificationManager(applicationContext)
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val isStopAction = intent?.action == ACTION_STOP
        val activeRuns = intent?.getIntExtra(EXTRA_ACTIVE_RUNS, 0) ?: 0
        val isStopIntent = isStopAction || activeRuns <= 0
        val needsForegroundFulfillment = !isStopIntent || coordinator.hasPendingForegroundStart()
        if (!needsForegroundFulfillment) {
            stopForegroundAndSelf(startId)
            return START_NOT_STICKY
        }
        val status = intent?.getStringExtra(EXTRA_STATUS)
            ?.let { raw -> AgentRunActivityStatus.entries.firstOrNull { it.name == raw } }
            ?: AgentRunActivityStatus.THINKING
        val progressPercent = if (intent?.hasExtra(EXTRA_PROGRESS_PERCENT) == true) {
            intent.getIntExtra(EXTRA_PROGRESS_PERCENT, 0)
        } else {
            null
        }
        val notification = liveNotificationManager.buildActiveRunsNotification(
            activeRuns = activeRuns.coerceAtLeast(1),
            status = status,
            progressPercent = progressPercent
        )
        if (!startForegroundSafely(notification)) {
            coordinator.onForegroundStartFailed()
            stopForegroundAndSelf(startId)
            return START_NOT_STICKY
        }
        if (coordinator.onStartCommandHandled(isStopIntent = isStopIntent)) {
            stopForegroundAndSelf(startId)
        }
        return START_NOT_STICKY
    }

    override fun onTimeout(startId: Int, fgsType: Int) {
        coordinator.onDestroyed()
        stopForegroundAndSelf(startId)
    }

    override fun onDestroy() {
        coordinator.onDestroyed()
        stopForeground(STOP_FOREGROUND_REMOVE)
        super.onDestroy()
    }

    private fun stopForegroundAndSelf(startId: Int? = null) {
        stopForeground(STOP_FOREGROUND_REMOVE)
        if (startId != null) {
            stopSelf(startId)
        } else {
            stopSelf()
        }
    }

    private fun startForegroundSafely(notification: Notification): Boolean =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            startForegroundApi31(notification)
        } else {
            startForegroundLegacy(notification)
        }

    @RequiresApi(Build.VERSION_CODES.S)
    private fun startForegroundApi31(notification: Notification): Boolean = try {
        startForegroundWithType(notification)
        true
    } catch (_: ForegroundServiceStartNotAllowedException) {
        false
    } catch (_: SecurityException) {
        false
    }

    private fun startForegroundLegacy(notification: Notification): Boolean = try {
        startForegroundWithType(notification)
        true
    } catch (_: SecurityException) {
        false
    } catch (_: IllegalStateException) {
        false
    }

    private fun startForegroundWithType(notification: Notification) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(NOTIFICATION_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
        } else {
            startForeground(NOTIFICATION_ID, notification)
        }
    }

    companion object {
        const val ACTION_UPDATE = "sbtbiswas.AidenOnTheGo.notifications.action.UPDATE_ACTIVE_RUNS"
        const val ACTION_START = "sbtbiswas.AidenOnTheGo.notifications.action.START_ACTIVE_RUNS"
        const val ACTION_STOP = "sbtbiswas.AidenOnTheGo.notifications.action.STOP_ACTIVE_RUNS"
        const val EXTRA_ACTIVE_RUNS = "sbtbiswas.AidenOnTheGo.notifications.extra.ACTIVE_RUNS"
        const val EXTRA_STATUS = "sbtbiswas.AidenOnTheGo.notifications.extra.STATUS"
        const val EXTRA_PROGRESS_PERCENT = "sbtbiswas.AidenOnTheGo.notifications.extra.PROGRESS_PERCENT"
        const val NOTIFICATION_ID = AidenRemoteLiveNotificationManager.ACTIVE_RUNS_NOTIFICATION_ID
        internal val coordinator = AidenActiveRunServiceCoordinator()

        fun start(
            context: Context,
            activeRuns: Int,
            status: AgentRunActivityStatus = AgentRunActivityStatus.THINKING
        ) {
            update(context, activeRuns, status)
        }

        fun update(
            context: Context,
            activeRuns: Int,
            status: AgentRunActivityStatus = AgentRunActivityStatus.THINKING,
            progressPercent: Int? = null
        ) {
            if (activeRuns <= 0) {
                stop(context)
                return
            }
            val intent = Intent(context, AidenActiveRunService::class.java).apply {
                action = ACTION_UPDATE
                putExtra(EXTRA_ACTIVE_RUNS, activeRuns)
                putExtra(EXTRA_STATUS, status.name)
                if (progressPercent != null) putExtra(EXTRA_PROGRESS_PERCENT, progressPercent)
            }
            startSafely(context, intent)
        }

        fun stop(context: Context) {
            if (!coordinator.requestStop()) return
            try {
                context.stopService(Intent(context, AidenActiveRunService::class.java))
            } catch (_: RuntimeException) {
                // A stop refused by the platform must not crash the caller.
            }
        }

        private fun startSafely(context: Context, intent: Intent) {
            coordinator.beginStart()
            val started = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                startForegroundServiceApi31(context, intent)
            } else {
                try {
                    ContextCompat.startForegroundService(context, intent)
                    true
                } catch (_: IllegalStateException) {
                    // Background launch refused; there is no foreground privilege to monitor runs.
                    false
                } catch (_: SecurityException) {
                    // Missing permission or restricted profile; skip the foreground service.
                    false
                }
            }
            if (!started) {
                coordinator.onStartFailed()
            }
        }

        @RequiresApi(Build.VERSION_CODES.S)
        private fun startForegroundServiceApi31(context: Context, intent: Intent): Boolean = try {
            ContextCompat.startForegroundService(context, intent)
            true
        } catch (_: ForegroundServiceStartNotAllowedException) {
            // The app is in the background without foreground privileges; stay quiet.
            false
        } catch (_: IllegalStateException) {
            // Service start restricted; never crash from a notification update.
            false
        } catch (_: SecurityException) {
            // Foreground-service permission absent in this profile.
            false
        }
    }
}
