package com.j3vb.rustle

import android.Manifest
import android.app.Application
import android.app.Notification
import android.app.NotificationManager
import com.j3vb.rustle.core.Arrival
import com.j3vb.rustle.core.CoreException
import com.j3vb.rustle.core.MailCore
import com.j3vb.rustle.core.SharedCore
import com.j3vb.rustle.sample.SampleCore
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf

@RunWith(RobolectricTestRunner::class)
class MailCheckTest {
    private val app: Application = RuntimeEnvironment.getApplication()
    private val manager = app.getSystemService(NotificationManager::class.java)
    private val mail = listOf(Arrival(1, "Home", "Lotte", "Saturday"), Arrival(2, "Work", "Kade", "Invoice"))

    @Before
    fun allowed() {
        shadowOf(app).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        onScreen = false
    }

    private fun titles() = shadowOf(manager).allNotifications.map { it.extras.getString(Notification.EXTRA_TITLE) }

    @Test
    fun everyMailGetsItsOwnNotificationInOneGroup() {
        Notices(app).show(mail)
        assertEquals(listOf("Lotte", "Kade", "New mail").sortedBy { it }, titles().sortedBy { it })
        Notices(app).clear()
        assertEquals(emptyList<String>(), titles())
    }

    @Test
    fun withTheLockOnNoNamesShow() {
        SettingsModel(PhoneSettings.of(app)).lock(true)
        Notices(app).show(mail)
        assertEquals(listOf("New mail"), titles())
    }

    @Test
    fun nothingShowsWhenSwitchedOffOrWhileTheWindowShows() {
        onScreen = true
        Notices(app).show(mail)
        onScreen = false
        SettingsModel(PhoneSettings.of(app)).notifications(false)
        Notices(app).show(mail)
        assertEquals(emptyList<String>(), titles())
    }

    @Test
    fun aProblemWithoutAWindowIsNotifiedAndKeptOnce() {
        SettingsModel(PhoneSettings.of(app)).lock(false)
        assertEquals(true, Notices(app).problem("Not sent: refused."))
        assertEquals(listOf("Rustle"), titles())
        assertEquals("Not sent: refused.", Notices(app).takeProblems())
        assertNull(Notices(app).takeProblems())
        onScreen = true
        assertEquals(false, Notices(app).problem("Not sent: again."))
        assertNull(Notices(app).takeProblems())
    }

    /** An intent with a package is not the launcher's, and starts a second window. */
    @Test
    fun aNotificationOnlyBringsTheAppForward() {
        Notices(app).show(mail)
        val intents = shadowOf(manager).allNotifications.mapNotNull { it.contentIntent }
        assertEquals(false, intents.isEmpty())
        for (intent in intents) assertNull(shadowOf(intent).savedIntent.`package`)
    }

    @Test
    fun notificationsAreAskedForOnceUntilSwitchedOnAgain() {
        val file = InMemory()
        assertEquals(false, mayAsk(file, on = true, hasAccounts = false))
        assertEquals(true, mayAsk(file, on = true, hasAccounts = true))
        assertEquals(false, mayAsk(file, on = true, hasAccounts = true))
        assertEquals(false, mayAsk(file, on = false, hasAccounts = true))
        assertEquals(true, mayAsk(file, on = true, hasAccounts = true))
    }

    private class Checked(private val fails: Boolean) : MailCore by SampleCore(1_797_000_000) {
        var looks = 0
        val closed = CompletableDeferred<Unit>()

        override suspend fun checkMail() {
            looks++
            if (fails) throw CoreException("No connection")
        }

        override suspend fun shutdown() {
            closed.complete(Unit)
        }
    }

    @Test
    fun aCheckClosesTheMailboxAlsoWhenItFails() = runBlocking {
        for (fails in listOf(false, true)) {
            val core = Checked(fails)
            checkOnce(app, SharedCore { core })
            assertEquals(1, core.looks)
            withTimeout(5_000) { core.closed.await() }
        }
    }

    @Test
    fun theWindowAndTheCheckShareOneMailbox() = runBlocking {
        val cores = SharedCore { Checked(false) }
        val window = cores.hold(app) as Checked
        checkOnce(app, cores)
        assertEquals(1, window.looks)
        assertEquals(false, window.closed.isCompleted)
        assertSame(window, cores.hold(app))
        cores.release()
        cores.release()
        withTimeout(5_000) { window.closed.await() }
        assertNotSame(window, cores.hold(app))
    }
}
