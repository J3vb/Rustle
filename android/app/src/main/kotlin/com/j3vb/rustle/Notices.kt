// The notifications about new mail: one for each mail, held together in one group. With the
// lock on they say only that there is mail.
package com.j3vb.rustle

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import com.j3vb.rustle.core.Arrival

private const val CHANNEL = "new-mail"
private const val GROUP = "new-mail"
private const val ONE = "mail"

/** True while the window of Rustle shows: then the list says it all. */
@Volatile
internal var onScreen = false

class Notices(context: Context) {
    private val app = context.applicationContext
    private val manager = app.getSystemService(NotificationManager::class.java)

    fun show(mail: List<Arrival>) {
        if (onScreen || mail.isEmpty()) return
        val settings = SettingsModel(PhoneSettings.of(app)).settings.value
        if (!settings.notifications || !allowed()) return
        manager.createNotificationChannel(
            NotificationChannel(CHANNEL, "New mail", NotificationManager.IMPORTANCE_DEFAULT),
        )
        if (settings.lock) {
            manager.notify(ONE, 0, unnamed())
            return
        }
        for (one in mail) {
            val notice = builder()
                .setContentTitle(one.from)
                .setContentText(one.subject)
                .setSubText(one.account.ifEmpty { null })
                .setGroup(GROUP)
                .setVisibility(Notification.VISIBILITY_PRIVATE)
                .setPublicVersion(unnamed())
                .build()
            manager.notify(ONE, one.id.toInt(), notice)
        }
        manager.notify(GROUP, 0, builder().setContentTitle("New mail").setGroup(GROUP).setGroupSummary(true).build())
    }

    fun clear() = manager.cancelAll()

    private fun allowed() = Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
        app.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED

    private fun unnamed() = builder().setContentTitle("New mail").build()

    private fun builder(): Notification.Builder {
        val open = app.packageManager.getLaunchIntentForPackage(app.packageName)
        return Notification.Builder(app, CHANNEL)
            .setSmallIcon(R.drawable.ic_notification)
            .setCategory(Notification.CATEGORY_EMAIL)
            .setAutoCancel(true)
            .apply {
                if (open != null) {
                    setContentIntent(PendingIntent.getActivity(app, 0, open, PendingIntent.FLAG_IMMUTABLE))
                }
            }
    }
}
