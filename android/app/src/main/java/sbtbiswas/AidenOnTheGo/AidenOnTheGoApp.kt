package sbtbiswas.AidenOnTheGo

import android.app.Application
import android.app.ActivityManager
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.Context
import android.os.Build
import androidx.core.content.edit
import sbtbiswas.AidenOnTheGo.diagnostics.AidenDiagnosticArea
import sbtbiswas.AidenOnTheGo.diagnostics.AidenDiagnosticCode
import sbtbiswas.AidenOnTheGo.diagnostics.AidenDiagnosticEvent
import sbtbiswas.AidenOnTheGo.diagnostics.AidenDiagnosticOutcome
import sbtbiswas.AidenOnTheGo.diagnostics.AidenDiagnostics
import sbtbiswas.AidenOnTheGo.features.demo.AidenDemoBootstrap
import sbtbiswas.AidenOnTheGo.features.demo.AidenDemoLaunch
import sbtbiswas.AidenOnTheGo.networking.AidenConnectivityNetworkAvailability

class AidenOnTheGoApp : Application() {
    /** Process-wide reachability so demo and real containers share one registration. */
    private val networkAvailability: AidenConnectivityNetworkAvailability by lazy {
        AidenConnectivityNetworkAvailability(this)
    }

    /** Created on first Activity use so Application startup stays free of store I/O. */
    val container: AidenAppContainer by lazy {
        AidenAppContainer(this, sharedNetworkAvailability = networkAvailability)
    }

    private var cachedDemoContainer: Pair<AidenDemoLaunch, AidenAppContainer>? = null

    @Synchronized
    fun demoContainer(launch: AidenDemoLaunch): AidenAppContainer {
        val existing = cachedDemoContainer
        if (existing != null) {
            if (existing.first == launch) return existing.second
            existing.second.close()
        }
        val created = AidenAppContainer(
            this,
            AidenDemoBootstrap.start(launch),
            sharedNetworkAvailability = networkAvailability
        )
        cachedDemoContainer = launch to created
        return created
    }

    override fun onCreate() {
        super.onCreate()
        AidenDiagnostics.record(AidenDiagnosticArea.APP, AidenDiagnosticEvent.LAUNCH, AidenDiagnosticOutcome.STARTED)
        recordPriorTermination()
        createNotificationChannels()
    }

    private fun recordPriorTermination() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return
        try {
            val manager = getSystemService(Context.ACTIVITY_SERVICE) as? ActivityManager ?: return
            val latest = manager.getHistoricalProcessExitReasons(packageName, 0, 1).firstOrNull() ?: return
            val code = projectPriorTerminationReason(latest.reason) ?: return
            val preferences = getSharedPreferences("aiden_diagnostics", Context.MODE_PRIVATE)
            if (preferences.getLong("last_exit_timestamp", -1L) == latest.timestamp) return
            preferences.edit { putLong("last_exit_timestamp", latest.timestamp) }
            AidenDiagnostics.record(
                AidenDiagnosticArea.PRIOR_TERMINATION,
                AidenDiagnosticEvent.PRIOR_TERMINATION_OBSERVED,
                AidenDiagnosticOutcome.DEGRADED,
                code
            )
        } catch (_: RuntimeException) {
            // Prior-termination evidence must never interfere with application startup.
        }
    }

    private fun createNotificationChannels() {
        val name = getString(R.string.notification_channel_agent_runs)
        val descriptionText = getString(R.string.notification_channel_agent_runs_description)
        val importance = NotificationManager.IMPORTANCE_LOW
        val channel = NotificationChannel(AGENT_RUN_CHANNEL_ID, name, importance).apply {
            description = descriptionText
        }
        val notificationManager: NotificationManager =
            getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        notificationManager.createNotificationChannel(channel)
        val scheduledChannel = NotificationChannel(SCHEDULED_RUNS_CHANNEL_ID, getString(R.string.notification_channel_scheduled_runs), NotificationManager.IMPORTANCE_DEFAULT).apply {
            description = getString(R.string.notification_channel_scheduled_runs_description)
        }
        notificationManager.createNotificationChannel(scheduledChannel)
    }

    companion object {
        const val AGENT_RUN_CHANNEL_ID = "aiden_agent_run_channel"
        const val SCHEDULED_RUNS_CHANNEL_ID = "aiden_scheduled_runs_channel"

        internal fun projectPriorTerminationReason(reason: Int): AidenDiagnosticCode? = when (reason) {
            android.app.ApplicationExitInfo.REASON_CRASH,
            android.app.ApplicationExitInfo.REASON_CRASH_NATIVE -> AidenDiagnosticCode.CRASH
            android.app.ApplicationExitInfo.REASON_ANR -> AidenDiagnosticCode.ANR
            android.app.ApplicationExitInfo.REASON_LOW_MEMORY -> AidenDiagnosticCode.LOW_MEMORY
            else -> null
        }
    }
}
