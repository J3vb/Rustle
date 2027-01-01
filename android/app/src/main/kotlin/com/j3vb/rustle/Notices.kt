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
private const val PROBLEM = "problem"
private const val UNSAID = "unsaid-problems"
private const val ASKED = "asked-to-notify"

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
        channel()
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

    /**
     * Something did not work. While no window shows it is kept until one does, with a notification.
     * False: the window is there to say it.
     */
    fun problem(what: String): Boolean {
        if (onScreen) return false
        val file = PhoneSettings.of(app)
        val line = what.replace('\n', ' ')
        val before = file.read(UNSAID).orEmpty().lines()
        val kept = before.filter { it.isNotEmpty() && it != line }
        file.write(UNSAID, (kept + line).takeLast(5).joinToString("\n"))
        if (allowed()) {
            channel()
            // The reason can name people, so the lock hides it.
            val locked = SettingsModel(file).settings.value.lock
            val text = if (locked) "Something did not work. Open Rustle." else line
            val notice = builder()
                .setContentTitle("Rustle")
                .setContentText(text)
                .setStyle(Notification.BigTextStyle().bigText(text))
                .setVisibility(Notification.VISIBILITY_PRIVATE)
                // The same trouble on a later try does not ring again.
                .setOnlyAlertOnce(line in before)
                .build()
            manager.notify(PROBLEM, 0, notice)
        }
        return true
    }

    /** What [problem] kept, once. */
    fun takeProblems(): String? {
        val file = PhoneSettings.of(app)
        val kept = file.read(UNSAID).orEmpty()
        if (kept.isEmpty()) return null
        file.write(UNSAID, "")
        return kept
    }

    fun clear() = manager.cancelAll()

    private fun channel() = manager.createNotificationChannel(
        NotificationChannel(CHANNEL, "New mail", NotificationManager.IMPORTANCE_DEFAULT),
    )

    private fun allowed() = Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
        app.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED

    private fun unnamed() = builder().setContentTitle("New mail").build()

    private fun builder(): Notification.Builder {
        // As the launcher's own intent has no package: with one, Android starts a second window.
        val open = app.packageManager.getLaunchIntentForPackage(app.packageName)?.setPackage(null)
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

/** Ask for notifications once. Switching them off and on again asks again. */
internal fun mayAsk(file: SettingsFile, on: Boolean, hasAccounts: Boolean): Boolean {
    if (!on) file.write(ASKED, "")
    if (!on || !hasAccounts || file.read(ASKED) == "yes") return false
    file.write(ASKED, "yes")
    return true
}
