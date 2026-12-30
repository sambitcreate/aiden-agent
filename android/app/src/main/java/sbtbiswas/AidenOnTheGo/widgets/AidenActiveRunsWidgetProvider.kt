package sbtbiswas.AidenOnTheGo.widgets

import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.Context
import android.view.View
import android.widget.RemoteViews
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.R

class AidenActiveRunsWidgetProvider : AppWidgetProvider() {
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
        val views = RemoteViews(context.packageName, R.layout.widget_active_runs)
        views.setOnClickPendingIntent(
            R.id.widget_active_root,
            aidenWidgetPendingIntent(context, REQUEST_OPEN, display.tapUri)
        )
        if (display.isUnpaired) {
            views.setViewVisibility(R.id.widget_active_badge, View.GONE)
            views.setViewVisibility(R.id.widget_active_summary_row, View.GONE)
            views.setViewVisibility(R.id.widget_active_needs_you, View.GONE)
            views.setViewVisibility(R.id.widget_active_headline, View.VISIBLE)
            views.setTextViewText(R.id.widget_active_headline, context.getString(R.string.widget_add_computer))
            views.setViewVisibility(R.id.widget_active_detail, View.GONE)
            return views
        }

        views.setViewVisibility(R.id.widget_active_summary_row, View.VISIBLE)
        views.setTextViewText(
            R.id.widget_active_computers,
            AidenWidgetText.computerSummary(context.resources, display)
        )
        views.setTextViewText(
            R.id.widget_active_run_count,
            AidenWidgetText.activeRunSummary(context.resources, display.activeRunCount)
        )
        if (display.showsNeedsYouBadge) {
            views.setViewVisibility(R.id.widget_active_badge, View.VISIBLE)
            views.setTextViewText(
                R.id.widget_active_badge,
                AidenWidgetText.needsYouBadge(context.resources, display.needsYouCount)
            )
        } else {
            views.setViewVisibility(R.id.widget_active_badge, View.GONE)
        }
        if (display.isRedacted && display.needsYouCount > 0) {
            views.setViewVisibility(R.id.widget_active_needs_you, View.VISIBLE)
            views.setTextViewText(
                R.id.widget_active_needs_you,
                AidenWidgetText.needsYouItems(context.resources, display.needsYouCount)
            )
        } else {
            views.setViewVisibility(R.id.widget_active_needs_you, View.GONE)
        }

        val headline = display.headline
        if (display.showsHeadline && headline != null) {
            views.setViewVisibility(R.id.widget_active_headline, View.VISIBLE)
            views.setTextViewText(R.id.widget_active_headline, headline)
        } else {
            views.setViewVisibility(R.id.widget_active_headline, View.GONE)
        }
        val detail = display.detail
        if (display.showsDetail && detail != null) {
            views.setViewVisibility(R.id.widget_active_detail, View.VISIBLE)
            views.setTextViewText(R.id.widget_active_detail, detail)
        } else {
            views.setViewVisibility(R.id.widget_active_detail, View.GONE)
        }
        return views
    }

    private companion object {
        const val REQUEST_OPEN = 0x4201
    }
}
