package com.j3vb.rustle

import android.Manifest
import android.content.Intent
import android.os.Looper
import android.view.WindowManager
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.printToString
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ViewModelProvider
import com.j3vb.rustle.core.SharedCore
import com.j3vb.rustle.sample.SampleCore
import org.junit.Assert.assertEquals
import org.junit.Assert.fail
import org.junit.Rule
import org.junit.Test
import org.junit.rules.ExternalResource
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
class MainActivityTest {
    /** The Rust library is for phones, so the window gets made-up mail here. Set before the window opens. */
    @get:Rule(order = 0)
    val madeUpMail = object : ExternalResource() {
        override fun before() {
            forgetFolders()
            cores = SharedCore { SampleCore(System.currentTimeMillis() / 1000) }
            background = { _, _ -> }
            // Or the question about notifications is the first thing the window starts.
            shadowOf(RuntimeEnvironment.getApplication()).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
            makeUpdater = { NoUpdates }
            makeLogs = { _, to -> to.writeText("made up") }
        }
    }

    @get:Rule(order = 1) val compose = createAndroidComposeRule<MainActivity>()

    /** Above the list. The same word stands in the folder menu, but there it can be tapped. */
    private fun title(text: String) = compose.onNode(hasText(text) and !hasClickAction())

    private fun back() =
        compose.activityRule.scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }

    @Test
    fun theAppStartsOpensAMailAndGoesBack() {
        title("Inbox").assertIsDisplayed()
        compose.onNodeWithText("Kade & Co").performClick()
        compose.onNodeWithContentDescription("Archive").assertIsDisplayed()
        // The back gesture of the phone closes the mail, not the app.
        back()
        title("Inbox").assertIsDisplayed()
        compose.onAllNodesWithContentDescription("Archive").assertCountEquals(0)
    }

    @Test
    fun sharingTheLogsAsksWhichAppGetsThem() {
        compose.onNodeWithContentDescription("Folders").performClick()
        compose.onNodeWithText("Settings").performClick()
        compose.onNodeWithText("Help").performScrollTo().performClick()
        compose.onNodeWithText("Share…").performScrollTo().performClick()
        var started: Intent? = null
        compose.waitUntil(5_000) {
            shadowOf(Looper.getMainLooper()).idle()
            compose.activityRule.scenario.onActivity { started = started ?: shadowOf(it).nextStartedActivity }
            started != null
        }
        assertEquals(Intent.ACTION_CHOOSER, started?.action)
    }

    @Test
    fun turningThePhoneKeepsTheMailOpen() {
        compose.onNodeWithText("Lotte Janssens").performClick()
        compose.activityRule.scenario.recreate()
        compose.onNodeWithText("Saturday plans").assertIsDisplayed()
        compose.onNodeWithContentDescription("Archive").assertIsDisplayed()
    }

    @Test
    fun backGoesFromAFolderToTheInbox() {
        compose.onNodeWithContentDescription("Folders").performClick()
        compose.onNodeWithText("Drafts").performClick()
        title("Drafts").assertIsDisplayed()
        back()
        title("Inbox").assertIsDisplayed()
        compose.onNodeWithText("Kade & Co").assertIsDisplayed()
    }

    @Test
    fun backGoesFromTheFormToTheChoicesToTheInbox() {
        compose.onNodeWithContentDescription("Folders").performClick()
        compose.onNodeWithText("Add account").performClick()
        compose.onNodeWithText("Other mail").performScrollTo().performClick()
        compose.onNodeWithContentDescription("Mail address").assertIsDisplayed()
        back()
        compose.onNodeWithText("Gmail").performScrollTo().assertIsDisplayed()
        back()
        title("Inbox").assertIsDisplayed()
    }

    @Test
    fun choosingASettingAndGoingBack() {
        compose.onNodeWithContentDescription("Folders").performClick()
        compose.onNodeWithText("Settings").performClick()
        compose.onNodeWithText("Reading").performClick()
        compose.onNodeWithText("Large").performScrollTo().performClick()
        compose.onNodeWithText("Large").assertIsSelected()
        back()
        back()
        title("Inbox").assertIsDisplayed()
    }

    /**
     * Two models made here, not the one of the open window: Robolectric gives that one another settings file than it
     * gives the test. On a phone there is one.
     */
    @Test
    fun aSettingIsStillThereWhenTheAppStartsAgain() {
        val phone = compose.activity.application
        MainModel(phone).app.settings.textSize(TextSize.Large)
        assertEquals(TextSize.Large, MainModel(phone).app.settings.settings.value.textSize)
    }

    @Test
    fun whatIsTypedSurvivesTurningThePhoneAndGoingBack() {
        compose.onNodeWithContentDescription("Write mail").performClick()
        compose.onNodeWithContentDescription("Subject").performTextInput("Old bike")
        compose.activityRule.scenario.recreate()
        compose.onNodeWithText("Old bike").assertIsDisplayed()
        back()
        compose.onNodeWithText("Kept in Drafts.").assertIsDisplayed()
        title("Inbox").assertIsDisplayed()
    }

    @Test
    fun turningThePhoneKeepsTheCursor() {
        compose.onNodeWithContentDescription("Write mail").performClick()
        compose.onNodeWithContentDescription("Your mail").performTextInput("One")
        compose.activityRule.scenario.recreate()
        compose.onNodeWithContentDescription("Your mail").performTextInput(" two")
        compose.onNodeWithText("One two", substring = true).assertExists()
    }

    @Test
    fun addingAFileOpensThePickerOfThePhone() {
        compose.onNodeWithContentDescription("Write mail").performClick()
        compose.onNodeWithContentDescription("Add a file").performClick()
        compose.waitForIdle()
        val asked = shadowOf(compose.activity).nextStartedActivityForResult.intent
        assertEquals(Intent.ACTION_OPEN_DOCUMENT, asked.action)
    }

    @Test
    fun withoutAScreenLockOnThePhoneTheLockStaysOff() {
        val main = ViewModelProvider(compose.activity)[MainModel::class.java]
        // Settings of another test can still be there.
        main.app.settings.lock(false)
        compose.onNodeWithContentDescription("Folders").performClick()
        compose.onNodeWithText("Settings").performClick()
        compose.onNodeWithText("Privacy and security").performClick()
        compose.onNodeWithText("Lock with your fingerprint").performScrollTo().assertIsOff().performClick()
        compose.waitForIdle()
        val notice = compose.onAllNodesWithText("First set a screen lock in the settings of the phone.")
        if (notice.fetchSemanticsNodes().isEmpty()) {
            val secure = PhoneLock(compose.activity).works
            val on = main.app.settings.settings.value.lock
            fail("No notice. Screen lock on the phone: $secure, lock on: $on\n${compose.onRoot().printToString()}")
        }
        compose.onNodeWithText("Lock with your fingerprint").assertIsOff()
    }

    @Test
    fun leavingLocksAndTurningThePhoneDoesNot() {
        val main = ViewModelProvider(compose.activity)[MainModel::class.java]
        main.app.settings.lock(true)
        main.app.settings.lockAfter(LockAfter.AtOnce)
        compose.activityRule.scenario.recreate()
        assertEquals(false, main.lock.locked.value)
        compose.activityRule.scenario.moveToState(Lifecycle.State.CREATED)
        assertEquals(true, main.lock.locked.value)
        // This phone has no fingerprint or PIN to ask for, and then the mail must not stay shut.
        compose.activityRule.scenario.moveToState(Lifecycle.State.RESUMED)
        title("Inbox").assertIsDisplayed()
    }

    @Test
    fun scanningAsksForTheCameraAndKeepsTheScreenOn() {
        fun staysOn(): Boolean {
            var flags = 0
            compose.activityRule.scenario.onActivity { flags = it.window.attributes.flags }
            return flags and WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON != 0
        }
        compose.onNodeWithContentDescription("Folders").performClick()
        compose.onNodeWithText("Add account").performClick()
        assertEquals(false, staysOn())
        compose.onNodeWithText("From Rustle on your computer").performScrollTo().performClick()
        compose.waitForIdle()
        compose.activityRule.scenario.onActivity {
            val asked = shadowOf(it).lastRequestedPermission.requestedPermissions.toList()
            assertEquals(listOf(Manifest.permission.CAMERA), asked)
        }
        // Not allowed yet, so instead of the camera there is a button.
        compose.onNodeWithText("Allow the camera").assertExists()
        assertEquals(true, staysOn())
        back()
        compose.onNodeWithText("Where are your accounts now?").assertExists()
        assertEquals(false, staysOn())
    }

    /** Fits on the screen of a real phone. The one of the other tests is much smaller. */
    private fun openBill() {
        compose.onNodeWithText("Energy supplier").performClick()
        compose.onNodeWithText("bill-december.pdf").performClick()
    }

    @Test
    @Config(qualifiers = PHONE)
    fun openingAFileHandsItToAnotherApp() {
        openBill()
        compose.onNodeWithText("Open").performScrollTo().performClick()
        val phone = shadowOf(compose.activity.application)
        compose.waitUntil(10_000) {
            // The file comes from another thread, and the main one of these tests stands still by itself.
            shadowOf(Looper.getMainLooper()).idle()
            phone.peekNextStartedActivity() != null
        }
        val asked = phone.nextStartedActivity
        assertEquals(Intent.ACTION_VIEW, asked.action)
        assertEquals("bill-december.pdf", asked.data!!.lastPathSegment)
        assertEquals(Intent.FLAG_GRANT_READ_URI_PERMISSION, asked.flags)
    }

    @Test
    @Config(qualifiers = PHONE)
    fun savingAFileAsksForAFolder() {
        openBill()
        compose.onNodeWithText("Save").performScrollTo().performClick()
        compose.waitForIdle()
        val asked = shadowOf(compose.activity).nextStartedActivityForResult.intent
        assertEquals(Intent.ACTION_CREATE_DOCUMENT, asked.action)
        assertEquals("bill-december.pdf", asked.getStringExtra(Intent.EXTRA_TITLE))
    }
}

private const val PHONE = "w390dp-h844dp"
