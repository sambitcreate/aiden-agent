package sbtbiswas.AidenOnTheGo.widgets

import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.Context
import android.view.View
import android.widget.RemoteViews
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.R

class AidenQuickActionsWidgetProvider : AppWidgetProvider() {
    override fun onUpdate(context: Context, appWidgetManager: AppWidgetManager, appWidgetIds: IntArray) {
        if (appWidgetIds.isEmpty()) return
        val pendingResult = goAsync()
        val appContext = context.applicationContext
        AidenWidgetWork.scope.launch {
            try {
                val snapshot = AidenWidgetSnapshotStore(appContext).load()
                val views = buildRemoteViews(appContext, AidenWidgetDisplayModel.from(snapshot))
                appWidgetManager.updateAppWidget(appWidgetIds, views)
            } catch (_: Exception) {
                runCatching {
                    val fallback = buildRemoteViews(appContext, AidenWidgetDisplayModel.from(null))
                    appWidgetManager.updateAppWidget(appWidgetIds, fallback)
                }
            } finally {
                pendingResult.finish()
            }
        }
    }

    private fun buildRemoteViews(context: Context, display: AidenWidgetDisplayModel): RemoteViews {
        val views = RemoteViews(context.packageName, R.layout.widget_quick_actions)
        if (display.showsNeedsYouBadge) {
            views.setViewVisibility(R.id.widget_quick_badge, View.VISIBLE)
            views.setTextViewText(
                R.id.widget_quick_badge,
                AidenWidgetText.needsYouBadge(context.resources, display.needsYouCount)
            )
        } else {
            views.setViewVisibility(R.id.widget_quick_badge, View.GONE)
        }
        QUICK_ACTION_BINDINGS.forEach { binding ->
            bindAction(views, context, binding.viewId, binding.requestCode, binding.action)
        }
        views.setOnClickPendingIntent(
            R.id.widget_quick_badge,
            aidenWidgetPendingIntent(context, REQUEST_BADGE_INBOX, AidenWidgetLinks.INBOX)
        )
        return views
    }

    private fun bindAction(
        views: RemoteViews,
        context: Context,
        viewId: Int,
        requestCode: Int,
        action: AidenWidgetQuickAction
    ) {
        val intent = aidenWidgetPendingIntent(context, requestCode, AidenWidgetLinks.quickActionUri(action))
        views.setOnClickPendingIntent(viewId, intent)
    }

    internal data class QuickActionBinding(
        val viewId: Int,
        val requestCode: Int,
        val action: AidenWidgetQuickAction
    )

    internal companion object {
        const val REQUEST_NEW_CHAT = 0x4101
        const val REQUEST_LIVE_VOICE = 0x4102
        const val REQUEST_INBOX = 0x4103
        const val REQUEST_BOTS = 0x4104
        const val REQUEST_BADGE_INBOX = 0x4105
        const val REQUEST_WORKSPACES = 0x4106

        val QUICK_ACTION_BINDINGS = listOf(
            QuickActionBinding(R.id.widget_quick_new_chat, REQUEST_NEW_CHAT, AidenWidgetQuickAction.NEW_CHAT),
            QuickActionBinding(R.id.widget_quick_inbox, REQUEST_INBOX, AidenWidgetQuickAction.INBOX),
            QuickActionBinding(R.id.widget_quick_live_voice, REQUEST_LIVE_VOICE, AidenWidgetQuickAction.LIVE_VOICE),
            QuickActionBinding(R.id.widget_quick_workspaces, REQUEST_WORKSPACES, AidenWidgetQuickAction.WORKSPACES),
            QuickActionBinding(R.id.widget_quick_bots, REQUEST_BOTS, AidenWidgetQuickAction.BOTS)
        )
    }
}
