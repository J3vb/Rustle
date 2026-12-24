package com.j3vb.rustle

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertHasClickAction
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasStateDescription
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import com.github.takahirom.roborazzi.captureRoboImage
import com.j3vb.rustle.sample.SampleCore
import com.j3vb.rustle.ui.NightTheme
import com.j3vb.rustle.ui.Now
import com.j3vb.rustle.ui.RustleScreens
import com.j3vb.rustle.ui.Words
import java.time.ZoneId
import java.time.ZonedDateTime
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** The screens at the size of the design, on made-up mail and at a fixed time. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(qualifiers = "w390dp-h844dp-xhdpi")
class ScreensTest {
    @get:Rule val compose = createComposeRule()

    private val zone = ZoneId.of("Europe/Brussels")
    private val now = Now(ZonedDateTime.of(2026, 12, 18, 21, 42, 0, 0, zone).toEpochSecond(), zone)

    private fun show(letters: Float = 1f) {
        val model = AppModel(SampleCore(now.seconds), CoroutineScope(Dispatchers.Unconfined))
        compose.setContent {
            val density = Density(LocalDensity.current.density, letters)
            CompositionLocalProvider(LocalDensity provides density) {
                NightTheme(FONTS) {
                    // A web view draws nothing in these tests, so the page is only named.
                    RustleScreens(model, { now }) { mail, modifier ->
                        Box(modifier) {
                            Words("Page of ${mail.row.from}", Modifier.padding(20.dp), color = Color.Black)
                        }
                    }
                }
            }
        }
    }

    private fun picture(name: String) = compose.onRoot().captureRoboImage("build/outputs/roborazzi/$name.png")

    @Test
    fun inbox() {
        show()
        compose.onNodeWithText("All inboxes · 2 unread").assertIsDisplayed()
        compose.onNodeWithText("Synced 21:41 · next check 21:56").assertIsDisplayed()
        compose.onNodeWithText("Your parcel is on its way").assertIsDisplayed()
        compose.onAllNodes(hasStateDescription("Unread")).assertCountEquals(2)
        picture("inbox")
    }

    @Test
    fun readingAMailAndGoingBack() {
        show()
        compose.onNodeWithText("Kade & Co").performClick()
        compose.onNodeWithText("to me · today 20:14").assertIsDisplayed()
        compose.onNodeWithText("Page of Kade & Co").assertIsDisplayed()
        picture("reading")
        compose.onNodeWithText("Show").performClick()
        compose.onAllNodesWithText("Pictures hidden for this sender").assertCountEquals(0)
        compose.onNodeWithContentDescription("Back").performClick()
        compose.onNodeWithText("All inboxes · 1 unread").assertIsDisplayed()
    }

    @Test
    fun aFilterThatFindsNothingSaysSo() {
        show()
        compose.onNodeWithText("Flagged").performClick()
        compose.onNodeWithText("Flagged").assertIsSelected()
        compose.onNodeWithText("Thomas Peeters").performClick()
        compose.onNodeWithContentDescription("Remove flag").performClick()
        compose.onNodeWithContentDescription("Back").performClick()
        compose.onNodeWithText("No flagged mail").assertIsDisplayed()
        picture("nothing-flagged")
    }

    @Test
    fun deletingGoesBackToTheListWithoutTheMail() {
        show()
        compose.onNodeWithText("Lotte Janssens").performClick()
        compose.onNodeWithContentDescription("Delete").performClick()
        compose.onNodeWithText("Kade & Co").assertIsDisplayed()
        compose.onAllNodesWithText("Lotte Janssens").assertCountEquals(0)
    }

    @Test
    fun theButtonsAreBigEnoughForAThumb() {
        show()
        for (label in listOf("Folders", "Search")) {
            compose.onNodeWithContentDescription(label).assertHasClickAction().assertHeightIsAtLeast(48.dp)
        }
        compose.onNodeWithText("Unread").assertHeightIsAtLeast(48.dp)
    }

    @Test
    fun bigLetters() {
        show(letters = 1.6f)
        picture("inbox-big-letters")
        compose.onNodeWithText("Kade & Co").performClick()
        compose.onNodeWithText("Reply all").assertIsDisplayed()
        picture("reading-big-letters")
    }
}
