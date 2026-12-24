package com.j3vb.rustle

import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

@RunWith(RobolectricTestRunner::class)
class MainActivityTest {
    @get:Rule val compose = createAndroidComposeRule<MainActivity>()

    @Test
    fun theAppStartsOpensAMailAndGoesBack() {
        compose.onNodeWithText("Inbox").assertIsDisplayed()
        compose.onNodeWithText("Kade & Co").performClick()
        compose.onNodeWithContentDescription("Archive").assertIsDisplayed()
        // The back gesture of the phone closes the mail, not the app.
        compose.activityRule.scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
        compose.onNodeWithText("Inbox").assertIsDisplayed()
        compose.onAllNodesWithContentDescription("Archive").assertCountEquals(0)
    }

    @Test
    fun turningThePhoneKeepsTheMailOpen() {
        compose.onNodeWithText("Lotte Janssens").performClick()
        compose.activityRule.scenario.recreate()
        compose.onNodeWithText("Saturday plans").assertIsDisplayed()
        compose.onNodeWithContentDescription("Archive").assertIsDisplayed()
    }
}
