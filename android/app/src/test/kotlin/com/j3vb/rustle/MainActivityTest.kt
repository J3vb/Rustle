package com.j3vb.rustle

import android.content.Intent
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import androidx.lifecycle.ViewModelProvider
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf

@RunWith(RobolectricTestRunner::class)
class MainActivityTest {
    @get:Rule val compose = createAndroidComposeRule<MainActivity>()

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
    fun aSettingIsKeptOnThePhone() {
        compose.onNodeWithContentDescription("Folders").performClick()
        compose.onNodeWithText("Settings").performClick()
        compose.onNodeWithText("Reading").performClick()
        compose.onNodeWithText("Large").performScrollTo().performClick()
        compose.onNodeWithText("Large").assertIsSelected()
        // A new model reads the settings the way the app does when it starts again.
        val again = MainModel(compose.activity.application).app.settings.settings.value
        val phone = compose.activity.application
        val file = phone.getSharedPreferences("settings", 0)
        val main = ViewModelProvider(compose.activity)[MainModel::class.java]
        fun look(owner: Any, name: String) =
            owner.javaClass.getDeclaredField(name).apply { isAccessible = true }.get(owner)!!
        val used = look(look(main, "file"), "preferences") as android.content.SharedPreferences
        val disk = java.io.File(phone.dataDir, "shared_prefs").listFiles().orEmpty().map { it.name to it.readText() }
        var kept = "now ${file.all}, used ${used.all}, one ${file === used}, disk $disk"
        used.edit().putString("a", "b").apply()
        kept += ", after apply ${used.all}"
        used.edit().putString("c", "d").commit()
        kept += ", after commit ${used.all}"
        main.app.settings.textSize(TextSize.Small)
        kept += ", after the model ${used.all} ${file.all}, looper ${org.robolectric.shadows.ShadowLooper.looperMode()}"
        assertEquals(kept, TextSize.Large, again.textSize)
        back()
        back()
        title("Inbox").assertIsDisplayed()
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
    fun addingAFileOpensThePickerOfThePhone() {
        compose.onNodeWithContentDescription("Write mail").performClick()
        compose.onNodeWithContentDescription("Add a file").performClick()
        compose.waitForIdle()
        val asked = shadowOf(compose.activity).nextStartedActivityForResult.intent
        assertEquals(Intent.ACTION_OPEN_DOCUMENT, asked.action)
    }
}
