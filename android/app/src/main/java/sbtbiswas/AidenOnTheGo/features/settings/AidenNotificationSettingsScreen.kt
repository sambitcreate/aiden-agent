package sbtbiswas.AidenOnTheGo.features.settings

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.content.Intent
import android.os.Build
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Bolt
import androidx.compose.material.icons.outlined.ChatBubbleOutline
import androidx.compose.material.icons.outlined.CheckCircle
import androidx.compose.material.icons.outlined.ErrorOutline
import androidx.compose.material.icons.outlined.EventRepeat
import androidx.compose.material.icons.outlined.Lock
import androidx.compose.material.icons.outlined.Notifications
import androidx.compose.material.icons.outlined.NotificationsOff
import androidx.compose.material.icons.outlined.NotificationsPaused
import androidx.compose.material.icons.outlined.Schedule
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material.icons.outlined.SmartToy
import androidx.compose.material.icons.outlined.Visibility
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.core.app.ActivityCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.edit
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics

/** Device-local notification choices shown on the Notifications settings page. */
data class AidenNotificationSettingsState(
    val hideSensitiveDetailsOnLockScreen: Boolean = true,
    val approvalsAndQuestions: Boolean = true,
    val finishedRuns: Boolean = true,
    val botRoutines: Boolean = true,
    val liveUpdates: Boolean = true,
    val pushAlertsAvailable: Boolean = false,
    val pushAlertsEnabled: Boolean = false,
    val pushAlertsBusy: Boolean = false,
    val runFailedEnabled: Boolean = true,
    val showMessageText: Boolean = true,
    val replyTextOnLockScreen: Boolean = false,
    val quietInOpenChat: Boolean = true
)

/** Every write the Notifications page asks its store to perform. */
data class AidenNotificationSettingsCallbacks(
    val onHideSensitiveDetailsChange: (Boolean) -> Unit = {},
    val onApprovalsAndQuestionsChange: (Boolean) -> Unit = {},
    val onFinishedRunsChange: (Boolean) -> Unit = {},
    val onBotRoutinesChange: (Boolean) -> Unit = {},
    val onLiveUpdatesChange: (Boolean) -> Unit = {},
    val onPushAlertsChange: (Boolean) -> Unit = {},
    val onRunFailedChange: (Boolean) -> Unit = {},
    val onShowMessageTextChange: (Boolean) -> Unit = {},
    val onReplyTextOnLockScreenChange: (Boolean) -> Unit = {},
    val onQuietInOpenChatChange: (Boolean) -> Unit = {}
)

enum class AidenNotificationPermissionSummary { ON, OFF }

enum class AidenNotificationLockScreenSummary { REDACTED, VISIBLE }

enum class AidenNotificationPushSummary { UNAVAILABLE, OFF, ON }

data class AidenNotificationCategorySummary(
    val enabledCount: Int,
    val totalCount: Int
) {
    val allOff: Boolean get() = enabledCount == 0
}

/** Pure summaries for the Notifications page's copy and state decisions. */
object AidenNotificationSettingsSummary {
    const val CATEGORY_COUNT = 4

    fun permission(notificationsEnabled: Boolean): AidenNotificationPermissionSummary =
        if (notificationsEnabled) AidenNotificationPermissionSummary.ON else AidenNotificationPermissionSummary.OFF

    fun lockScreenPrivacy(hideSensitiveDetails: Boolean): AidenNotificationLockScreenSummary =
        if (hideSensitiveDetails) AidenNotificationLockScreenSummary.REDACTED else AidenNotificationLockScreenSummary.VISIBLE

    fun categories(state: AidenNotificationSettingsState): AidenNotificationCategorySummary {
        val enabled = listOf(
            state.approvalsAndQuestions,
            state.finishedRuns,
            state.botRoutines,
            state.liveUpdates
        ).count { it }
        return AidenNotificationCategorySummary(enabledCount = enabled, totalCount = CATEGORY_COUNT)
    }

    fun pushAlerts(state: AidenNotificationSettingsState): AidenNotificationPushSummary = when {
        !state.pushAlertsAvailable -> AidenNotificationPushSummary.UNAVAILABLE
        state.pushAlertsEnabled -> AidenNotificationPushSummary.ON
        else -> AidenNotificationPushSummary.OFF
    }
}

/**
 * Notifications: Android's system permission, lock-screen redaction, which run alerts
 * this phone shows, and the opt-in push relay.
 */
@Composable
fun AidenNotificationSettingsScreen(
    state: AidenNotificationSettingsState,
    callbacks: AidenNotificationSettingsCallbacks,
    onNavigateBack: () -> Unit
) {
    val context = LocalContext.current
    val haptics = LocalAidenHaptics.current
    var notificationsEnabled by remember { mutableStateOf(notificationsEnabled(context)) }
    var notificationPermissionRequested by remember {
        mutableStateOf(hasRequestedNotificationPermission(context))
    }
    var showNotificationRationale by remember { mutableStateOf(notificationPermissionRationale(context)) }
    val notificationPermissionLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission()
    ) { granted ->
        notificationPermissionRequested = true
        markNotificationPermissionRequested(context)
        notificationsEnabled = granted || notificationsEnabled(context)
        showNotificationRationale = notificationPermissionRationale(context)
    }
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) {
        notificationsEnabled = notificationsEnabled(context)
        showNotificationRationale = notificationPermissionRationale(context)
    }

    val permission = AidenNotificationSettingsSummary.permission(notificationsEnabled)
    val privacy = AidenNotificationSettingsSummary.lockScreenPrivacy(state.hideSensitiveDetailsOnLockScreen)
    val categories = AidenNotificationSettingsSummary.categories(state)
    val push = AidenNotificationSettingsSummary.pushAlerts(state)
    val canRequestNotificationPermission = Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
        (!notificationPermissionRequested || showNotificationRationale)

    AidenSettingsScaffold(
        title = stringResource(R.string.settings_parity_notifications_title),
        onNavigateBack = onNavigateBack
    ) {
        item(key = "permission") {
            AidenSettingsGroup(
                title = stringResource(R.string.settings_parity_notifications_permission_group),
                footer = if (permission == AidenNotificationPermissionSummary.OFF) {
                    stringResource(R.string.settings_parity_notifications_permission_footer)
                } else {
                    null
                }
            ) {
                row {
                    AidenSettingsValueRow(
                        headline = stringResource(R.string.settings_parity_notifications_allow),
                        value = stringResource(
                            if (permission == AidenNotificationPermissionSummary.ON) {
                                R.string.settings_parity_notifications_status_on
                            } else {
                                R.string.settings_parity_notifications_status_off
                            }
                        ),
                        leadingIcon = if (permission == AidenNotificationPermissionSummary.ON) {
                            Icons.Outlined.Notifications
                        } else {
                            Icons.Outlined.NotificationsOff
                        }
                    )
                }
                if (permission == AidenNotificationPermissionSummary.OFF) {
                    row {
                        AidenSettingsNavigationRow(
                            headline = stringResource(
                                if (canRequestNotificationPermission) {
                                    R.string.settings_parity_notifications_turn_on
                                } else {
                                    R.string.settings_parity_notifications_open_settings
                                }
                            ),
                            supporting = stringResource(
                                if (canRequestNotificationPermission) {
                                    R.string.settings_parity_notifications_turn_on_supporting
                                } else {
                                    R.string.settings_parity_notifications_open_settings_supporting
                                }
                            ),
                            leadingIcon = if (canRequestNotificationPermission) {
                                Icons.Outlined.Notifications
                            } else {
                                Icons.Outlined.Settings
                            },
                            onClick = {
                                haptics.selection()
                                if (canRequestNotificationPermission) {
                                    notificationPermissionLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
                                } else {
                                    openAndroidNotificationSettings(context)
                                }
                            }
                        )
                    }
                }
            }
        }

        item(key = "privacy") {
            AidenSettingsGroup(
                title = stringResource(R.string.settings_parity_notifications_privacy_group),
                footer = stringResource(R.string.settings_parity_notifications_privacy_footer)
            ) {
                row {
                    AidenSettingsSwitchRow(
                        headline = stringResource(R.string.settings_parity_notifications_hide_lock_screen),
                        supporting = stringResource(
                            if (privacy == AidenNotificationLockScreenSummary.REDACTED) {
                                R.string.settings_parity_notifications_hide_lock_screen_on
                            } else {
                                R.string.settings_parity_notifications_hide_lock_screen_off
                            }
                        ),
                        checked = state.hideSensitiveDetailsOnLockScreen,
                        leadingIcon = Icons.Outlined.Lock,
                        onCheckedChange = { enabled ->
                            haptics.selection()
                            callbacks.onHideSensitiveDetailsChange(enabled)
                        }
                    )
                }
                row {
                    AidenSettingsSwitchRow(
                        headline = stringResource(R.string.settings_parity_notifications_show_message_text),
                        supporting = stringResource(R.string.settings_parity_notifications_show_message_text_supporting),
                        checked = state.showMessageText,
                        leadingIcon = Icons.Outlined.ChatBubbleOutline,
                        onCheckedChange = { enabled ->
                            haptics.selection()
                            callbacks.onShowMessageTextChange(enabled)
                        }
                    )
                }
                row {
                    AidenSettingsSwitchRow(
                        headline = stringResource(R.string.settings_parity_notifications_reply_lock_screen),
                        supporting = stringResource(R.string.settings_parity_notifications_reply_lock_screen_supporting),
                        checked = state.replyTextOnLockScreen,
                        leadingIcon = Icons.Outlined.Visibility,
                        onCheckedChange = { enabled ->
                            haptics.selection()
                            callbacks.onReplyTextOnLockScreenChange(enabled)
                        }
                    )
                }
                row {
                    AidenSettingsSwitchRow(
                        headline = stringResource(R.string.settings_parity_notifications_quiet_open_chat),
                        supporting = stringResource(R.string.settings_parity_notifications_quiet_open_chat_supporting),
                        checked = state.quietInOpenChat,
                        leadingIcon = Icons.Outlined.NotificationsPaused,
                        onCheckedChange = { enabled ->
                            haptics.selection()
                            callbacks.onQuietInOpenChatChange(enabled)
                        }
                    )
                }
            }
        }

        item(key = "alerts") {
            AidenSettingsGroup(
                title = stringResource(R.string.settings_parity_notifications_alerts_group),
                footer = stringResource(
                    if (categories.allOff) {
                        R.string.settings_parity_notifications_alerts_all_off
                    } else {
                        R.string.settings_parity_notifications_alerts_footer
                    }
                )
            ) {
                row {
                    AidenSettingsSwitchRow(
                        headline = stringResource(R.string.settings_parity_notifications_alerts_approvals),
                        supporting = stringResource(R.string.settings_parity_notifications_alerts_approvals_supporting),
                        checked = state.approvalsAndQuestions,
                        leadingIcon = Icons.Outlined.CheckCircle,
                        onCheckedChange = { enabled ->
                            haptics.selection()
                            callbacks.onApprovalsAndQuestionsChange(enabled)
                        }
                    )
                }
                row {
                    AidenSettingsSwitchRow(
                        headline = stringResource(R.string.settings_parity_notifications_alerts_finished),
                        supporting = stringResource(R.string.settings_parity_notifications_alerts_finished_supporting),
                        checked = state.finishedRuns,
                        leadingIcon = Icons.Outlined.Schedule,
                        onCheckedChange = { enabled ->
                            haptics.selection()
                            callbacks.onFinishedRunsChange(enabled)
                        }
                    )
                }
                row {
                    AidenSettingsSwitchRow(
                        headline = stringResource(R.string.settings_parity_notifications_alerts_run_failed),
                        supporting = stringResource(R.string.settings_parity_notifications_alerts_run_failed_supporting),
                        checked = state.runFailedEnabled,
                        leadingIcon = Icons.Outlined.ErrorOutline,
                        onCheckedChange = { enabled ->
                            haptics.selection()
                            callbacks.onRunFailedChange(enabled)
                        }
                    )
                }
                row {
                    AidenSettingsSwitchRow(
                        headline = stringResource(R.string.settings_parity_notifications_alerts_bot_routines),
                        supporting = stringResource(R.string.settings_parity_notifications_alerts_bot_routines_supporting),
                        checked = state.botRoutines,
                        leadingIcon = Icons.Outlined.EventRepeat,
                        onCheckedChange = { enabled ->
                            haptics.selection()
                            callbacks.onBotRoutinesChange(enabled)
                        }
                    )
                }
                row {
                    AidenSettingsSwitchRow(
                        headline = stringResource(R.string.settings_parity_notifications_alerts_live_updates),
                        supporting = stringResource(R.string.settings_parity_notifications_alerts_live_updates_supporting),
                        checked = state.liveUpdates,
                        leadingIcon = Icons.Outlined.Bolt,
                        onCheckedChange = { enabled ->
                            haptics.selection()
                            callbacks.onLiveUpdatesChange(enabled)
                        }
                    )
                }
            }
        }

        item(key = "push") {
            AidenSettingsGroup(
                title = stringResource(R.string.settings_parity_notifications_push_group),
                footer = stringResource(R.string.settings_parity_notifications_push_footer)
            ) {
                when (push) {
                    AidenNotificationPushSummary.UNAVAILABLE -> row(dividerInset = AidenSettingsDefaults.DividerInset) {
                        AidenSettingsMessageRow(stringResource(R.string.settings_parity_notifications_push_unavailable))
                    }
                    AidenNotificationPushSummary.OFF, AidenNotificationPushSummary.ON -> row {
                        AidenSettingsSwitchRow(
                            headline = stringResource(R.string.settings_parity_notifications_push_switch),
                            supporting = stringResource(
                                if (push == AidenNotificationPushSummary.ON) {
                                    R.string.settings_parity_notifications_push_supporting_on
                                } else {
                                    R.string.settings_parity_notifications_push_supporting_off
                                }
                            ),
                            checked = state.pushAlertsEnabled,
                            enabled = !state.pushAlertsBusy,
                            leadingIcon = if (state.pushAlertsEnabled) {
                                Icons.Outlined.Notifications
                            } else {
                                Icons.Outlined.SmartToy
                            },
                            onCheckedChange = { enabled ->
                                haptics.selection()
                                callbacks.onPushAlertsChange(enabled)
                            }
                        )
                    }
                }
            }
        }
    }
}

private const val NOTIFICATION_PERMISSION_PREFS = "aiden_notification_permission"
private const val NOTIFICATION_PERMISSION_REQUESTED = "requested"

private fun notificationsEnabled(context: Context): Boolean =
    NotificationManagerCompat.from(context).areNotificationsEnabled()

private fun notificationPermissionRationale(context: Context): Boolean {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return false
    return context.findNotificationActivity()?.let {
        ActivityCompat.shouldShowRequestPermissionRationale(it, Manifest.permission.POST_NOTIFICATIONS)
    } ?: false
}

private fun hasRequestedNotificationPermission(context: Context): Boolean =
    context.getSharedPreferences(NOTIFICATION_PERMISSION_PREFS, Context.MODE_PRIVATE)
        .getBoolean(NOTIFICATION_PERMISSION_REQUESTED, false)

private fun markNotificationPermissionRequested(context: Context) {
    context.getSharedPreferences(NOTIFICATION_PERMISSION_PREFS, Context.MODE_PRIVATE).edit {
        putBoolean(NOTIFICATION_PERMISSION_REQUESTED, true)
    }
}

private fun Context.findNotificationActivity(): Activity? =
    generateSequence(this) { (it as? ContextWrapper)?.baseContext }
        .filterIsInstance<Activity>()
        .firstOrNull()

private fun openAndroidNotificationSettings(context: Context) {
    val intent = Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
        .putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName)
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    runCatching { context.startActivity(intent) }
}
