package com.j3vb.rustle

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.swipeLeft
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertHasClickAction
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.click
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasStateDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import com.github.takahirom.roborazzi.captureRoboImage
import com.j3vb.rustle.core.LinkCheck
import com.j3vb.rustle.core.MailCore
import com.j3vb.rustle.sample.SampleCore
import com.j3vb.rustle.ui.AboutApp
import com.j3vb.rustle.ui.Camera
import com.j3vb.rustle.ui.CameraOff
import com.j3vb.rustle.ui.CodeFrame
import com.j3vb.rustle.ui.FileActions
import com.j3vb.rustle.ui.LockScreen
import com.j3vb.rustle.ui.NightTheme
import com.j3vb.rustle.ui.Now
import com.j3vb.rustle.ui.RustleScreens
import com.j3vb.rustle.ui.Words
import java.time.ZoneId
import java.time.ZonedDateTime
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.map
import org.junit.Assert.assertEquals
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

    private val asked = mutableListOf<String>()

    /** What the camera calls with the text of a code. */
    private var seen: (String) -> Unit = {}

    private fun show(
        letters: Float = 1f,
        updater: Updater = NoUpdates,
        core: MailCore = SampleCore(now.seconds),
    ): AppModel {
        val model = AppModel(core, CoroutineScope(Dispatchers.Unconfined), updater = updater)
        compose.setContent {
            val density = Density(LocalDensity.current.density, letters)
            CompositionLocalProvider(LocalDensity provides density) {
                NightTheme(FONTS) {
                    // A web view draws nothing in these tests, so the page is only named.
                    val about = AboutApp("0.4.0", openLink = {})
                    val files = FileActions(
                        open = { mail, file -> asked += "open $mail ${file.name}" },
                        save = { mail, file -> asked += "save $mail ${file.name}" },
                        share = { mail, file -> asked += "share $mail ${file.name}" },
                    )
                    val camera: Camera = { onRead, modifier ->
                        seen = onRead
                        Box(modifier, contentAlignment = Alignment.Center) { CodeFrame() }
                    }
                    RustleScreens(model, { now }, about, onAttach = {}, camera, files, { _, _ -> }) { mail, modifier ->
                        Box(modifier) {
                            Words("Page of ${mail.row.from}", Modifier.padding(20.dp), color = Color.Black)
                        }
                    }
                }
            }
        }
        return model
    }

    @Test
    fun aNewerVersionShowsUnderTheListAndUnderHelp() {
        val model = show(
            updater = object : Updater {
                override suspend fun find() = "0.7.0"

                override suspend fun download(version: String) = Unit
            },
        )
        model.updates.lookByItself()
        compose.onNodeWithText("Rustle 0.7.0 is available").assertIsDisplayed()
        picture("update-card")
        compose.onNodeWithText("Later").performClick()
        compose.onAllNodesWithText("Rustle 0.7.0 is available").assertCountEquals(0)
        model.settings.open(SettingsPage.Help)
        compose.onNodeWithText("Download 0.7.0").performClick()
        compose.onNodeWithText("Install 0.7.0").assertIsDisplayed()
        picture("update-help")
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
    fun swipingAMailAwayCanBeUndone() {
        show()
        compose.onNodeWithText("Lotte Janssens").performTouchInput { swipeLeft() }
        compose.onAllNodesWithText("Lotte Janssens").assertCountEquals(0)
        picture("swiped-away")
        compose.onNodeWithText("Undo").performClick()
        compose.onNodeWithText("Lotte Janssens").assertIsDisplayed()
    }

    @Test
    fun holdingAMailPicksIt() {
        show()
        compose.onNodeWithText("Kade & Co").performTouchInput { longClick() }
        compose.onNodeWithText("Lotte Janssens").performClick()
        compose.onNodeWithText("2 picked").assertIsDisplayed()
        picture("picked")
        compose.onNodeWithContentDescription("More").performClick()
        compose.onNodeWithText("Select all").performClick()
        compose.onNodeWithText("9 picked").assertIsDisplayed()
        compose.onNodeWithContentDescription("Stop picking").performClick()
        compose.onNodeWithText("All inboxes · 2 unread").assertIsDisplayed()
    }

    @Test
    fun swipingAnOpenMailShowsTheNextOne() {
        show()
        compose.onNodeWithText("Kade & Co").performClick()
        compose.onNodeWithText("Page of Kade & Co").performTouchInput { swipeLeft(startX = right, endX = left - 800f) }
        compose.onNodeWithText("Page of Lotte Janssens").assertIsDisplayed()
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

    @Test
    fun theFolderMenuGoesToAFolder() {
        show()
        compose.onNodeWithContentDescription("Folders").performClick()
        compose.onNodeWithText("Travel").assertIsDisplayed()
        // The other accounts start closed.
        compose.onNodeWithText("Work").assertHeightIsAtLeast(48.dp).assert(hasStateDescription("Closed"))
        picture("folder-menu")
        compose.onNodeWithText("Drafts").performClick()
        compose.onNode(hasText("Home") and !hasClickAction()).assertIsDisplayed()
        compose.onNodeWithText("Holiday photos").assertIsDisplayed()
        compose.onAllNodesWithText("Kade & Co").assertCountEquals(0)
    }

    @Test
    fun filesStandUnderTheSender() {
        show()
        compose.onNodeWithText("Thomas Peeters").performClick()
        compose.onNodeWithText("bracket.stl").assertIsDisplayed().assertHasClickAction()
            .assertHeightIsAtLeast(48.dp)
        compose.onNodeWithText("180 KB").assertIsDisplayed()
        picture("files")
    }

    @Test
    fun addingAnAccount() {
        show()
        compose.onNodeWithContentDescription("Folders").performClick()
        compose.onNodeWithText("Add account").performClick()
        compose.onNodeWithText("From Rustle on your computer").assertIsDisplayed()
        picture("add-account")
        compose.onNodeWithText("Other mail").performClick()
        compose.onNodeWithContentDescription("Mail address").performTextInput("sam@example.com")
        compose.onNodeWithContentDescription("Password").performTextInput("wrong")
        compose.onNodeWithText("Check and add").performClick()
        compose.onNodeWithText("The server does not accept this address and password.").assertIsDisplayed()
        compose.onNodeWithText("imap.example.com").assertIsDisplayed()
        picture("add-account-form")
        compose.onNodeWithText("Change").performClick()
        compose.onNodeWithContentDescription("Incoming server, port").assertIsDisplayed()
        picture("add-account-servers")
    }

    @Test
    fun theSettings() {
        show()
        compose.onNodeWithContentDescription("Folders").performClick()
        compose.onNodeWithText("Settings").performClick()
        compose.onNodeWithText("Home, Work, Club").assertIsDisplayed()
        picture("settings")
        compose.onNodeWithText("Reading").performClick()
        compose.onNodeWithText("Normal").assertIsSelected()
        compose.onNodeWithText("Extra large").performClick()
        compose.onNodeWithText("Extra large").assertIsSelected()
        picture("settings-reading")
        compose.onNodeWithContentDescription("Back").performClick()
        compose.onNodeWithText("Privacy and security").performClick()
        compose.onNodeWithText("Always show web pictures").assertIsOff().performClick()
        compose.onNodeWithText("Always show web pictures").assertIsOn()
        picture("settings-privacy")
    }

    @Test
    fun helpHasTheLogsToShareOrSave() {
        show()
        compose.onNodeWithContentDescription("Folders").performClick()
        compose.onNodeWithText("Settings").performClick()
        compose.onNodeWithText("Help").performScrollTo().performClick()
        compose.onNodeWithText("Logs for a problem").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("Save to phone").performScrollTo()
        picture("settings-help-logs")
    }

    @Test
    fun theSheetBehindTheThreeDots() {
        show()
        compose.onNodeWithText("Thomas Peeters").performClick()
        compose.onNodeWithContentDescription("More").performClick()
        compose.onNodeWithText("Clean view").assertIsDisplayed()
        compose.onAllNodesWithContentDescription("Archive").assertCountEquals(0)
        picture("sheet")
        compose.onNodeWithText("Colour tag").performClick()
        compose.onNodeWithText("Family").assertIsOff().performClick()
        compose.onNodeWithText("Family").assertIsOn()
        picture("sheet-tags")
        compose.onNodeWithContentDescription("Close menu").performTouchInput { click(topCenter) }
        compose.onNodeWithContentDescription("More").performClick()
        compose.onNodeWithText("Move to a folder").performClick()
        compose.onNodeWithText("Trash").performClick()
        compose.onNodeWithText("Kade & Co").assertIsDisplayed()
        compose.onAllNodesWithText("Thomas Peeters").assertCountEquals(0)
    }

    @Test
    fun searching() {
        show()
        compose.onNodeWithContentDescription("Search").performClick()
        compose.onNodeWithText("from:Lotte market").assertIsDisplayed()
        picture("search")
        compose.onNodeWithContentDescription("Search mail").performTextInput("printer")
        compose.waitUntil(5_000) {
            compose.onAllNodesWithText("1 mail in all accounts").fetchSemanticsNodes().isNotEmpty()
        }
        picture("search-found")
        compose.onNodeWithText("Re: printer files").performClick()
        compose.onNodeWithText("bracket.stl").assertIsDisplayed()
        compose.onNodeWithContentDescription("Back").performClick()
        compose.onNodeWithText("1 mail in all accounts").assertIsDisplayed()
        compose.onNodeWithContentDescription("Clear").performClick()
        compose.onNodeWithText("Look in").assertIsDisplayed()
    }

    @Test
    fun answeringAMail() {
        show()
        compose.onNodeWithText("Lotte Janssens").performClick()
        compose.onNodeWithText("Reply").performClick()
        compose.onNodeWithText("To Lotte Janssens").assertIsDisplayed()
        compose.onNodeWithText("Send").assertHasClickAction().assertHeightIsAtLeast(48.dp)
        compose.onNodeWithContentDescription("Your mail").performTextInput("Ten o'clock works for me.")
        picture("write-reply")
        compose.onNodeWithContentDescription("Show the mail of Lotte Janssens").performClick()
        compose.onNodeWithContentDescription("Hide the mail of Lotte Janssens").assertIsDisplayed()
        compose.onNodeWithText("Send").performClick()
        compose.onNodeWithText("Sending in a moment…").assertIsDisplayed()
        compose.onNodeWithText("Undo").performClick()
        compose.onNodeWithText("Ten o'clock works for me.").assertIsDisplayed()
    }

    @Test
    fun writingWithBoldAListAndALink() {
        show()
        compose.onNodeWithText("Lotte Janssens").performClick()
        compose.onNodeWithText("Reply").performClick()
        val mail = compose.onNodeWithContentDescription("Your mail")
        compose.onNodeWithContentDescription("Bold, lists and links").performClick()
        compose.onNodeWithContentDescription("Bold").assertHeightIsAtLeast(48.dp).performClick()
        compose.onNodeWithContentDescription("Bold").assertIsOn()
        mail.performTextInput("I bring:\n")
        compose.onNodeWithContentDescription("Bold").performClick()
        compose.onNodeWithContentDescription("List").performClick()
        mail.performTextInput("coffee")
        mail.performTextInput("\n")
        compose.onNodeWithContentDescription("Link").performClick()
        compose.onNodeWithText("Put it in").performClick()
        compose.onNodeWithText("This is not a web address.").assertIsDisplayed()
        compose.onNodeWithContentDescription("Words in the mail").performTextInput("the route")
        compose.onNodeWithContentDescription("Web address").performTextInput("example.com/route")
        picture("write-link")
        compose.onNodeWithText("Put it in").performClick()
        compose.onNodeWithText("I bring:\n• coffee\n• the route").assertIsDisplayed()
        picture("write-format")
    }

    @Test
    fun aForgottenFileIsAskedFor() {
        show()
        compose.onNodeWithText("Lotte Janssens").performClick()
        compose.onNodeWithText("Reply").performClick()
        compose.onNodeWithContentDescription("Your mail").performTextInput("The list is in the attachment.")
        compose.onNodeWithText("Send").performClick()
        compose.onNodeWithText("Did you forget a file?").assertIsDisplayed()
        compose.onNodeWithText("Add a file").assertHasClickAction()
        picture("write-forgot-file")
        compose.onNodeWithText("Send without a file").performClick()
        compose.onNodeWithText("Sending in a moment…").assertIsDisplayed()
    }

    @Test
    fun aNewMailShowsWhoItCanGoTo() {
        show()
        compose.onNodeWithContentDescription("Write mail").performClick()
        compose.onNodeWithText("Send").performClick()
        compose.onNodeWithText("Who is it for?").assertIsDisplayed()
        compose.onNodeWithContentDescription("To").performTextInput("marc@example.com,")
        compose.onNodeWithContentDescription("Remove marc@example.com").assertIsDisplayed()
        compose.onNodeWithText("Cc Bcc").performClick()
        compose.onNodeWithContentDescription("Bcc").assertIsDisplayed()
        picture("write-new")
    }

    @Test
    @Config(qualifiers = "w360dp-h640dp-xhdpi")
    fun writingWithLargeLettersOnASmallPhone() {
        show(letters = 1.6f)
        compose.onNodeWithText("Lotte Janssens").performClick()
        compose.onNodeWithText("Reply").performClick()
        compose.onNodeWithContentDescription("Show every field").performClick()
        compose.onNodeWithText("Send").assertIsDisplayed()
        picture("write-large-letters")
    }

    @Test
    fun theLockScreenHasAButtonAndNoMail() {
        var tapped = 0
        compose.setContent { NightTheme(FONTS) { LockScreen("Too many attempts.") { tapped++ } } }
        compose.onNodeWithText("Rustle is locked").assertIsDisplayed()
        compose.onNodeWithText("Too many attempts.").assertIsDisplayed()
        compose.onNodeWithText("Unlock").assertHeightIsAtLeast(48.dp).performClick()
        compose.runOnIdle { assertEquals(1, tapped) }
        picture("locked")
    }

    @Test
    fun turningTheLockOnShowsWhenItLocksAgain() {
        show()
        compose.onNodeWithContentDescription("Folders").performClick()
        compose.onNodeWithText("Settings").performClick()
        compose.onNodeWithText("Privacy and security").performClick()
        compose.onAllNodesWithText("Lock again").assertCountEquals(0)
        compose.onNodeWithText("Lock with your fingerprint").assertIsOff().performClick()
        compose.onNodeWithText("Lock with your fingerprint").assertIsOn()
        compose.onNodeWithText("After 1 minute").assertIsSelected()
        picture("settings-lock")
    }

    private fun scan() {
        show()
        compose.onNodeWithContentDescription("Folders").performClick()
        compose.onNodeWithText("Add account").performClick()
        compose.onNodeWithText("From Rustle on your computer").performClick()
    }

    @Test
    fun scanningTheCodeOfTheComputer() {
        scan()
        compose.onNodeWithText("The phone and computer must be on the same Wi-Fi.").assertIsDisplayed()
        picture("scan")
        compose.runOnIdle { seen("a code") }
        compose.onNodeWithText("123 456").assertIsDisplayed()
        compose.onNodeWithContentDescription("1 2 3 4 5 6").assertIsDisplayed()
        picture("scan-digits")
        compose.waitUntil(10_000) { compose.onAllNodesWithText("Go to your mail").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("2 accounts came over").assertIsDisplayed()
        picture("scan-done")
        compose.onNodeWithText("Go to your mail").performClick()
        compose.onNodeWithText("All inboxes · 2 unread").assertIsDisplayed()
    }

    @Test
    fun aCodeThatIsNotFromRustleSaysSo() {
        scan()
        compose.runOnIdle { seen("wrong") }
        compose.onNodeWithText("That is not the code Rustle shows.").assertIsDisplayed()
        picture("scan-failed")
        compose.onNodeWithText("Scan again").performClick()
        compose.onNodeWithText("Add an account by hand instead").performClick()
        compose.onNodeWithText("Other mail").assertIsDisplayed()
    }

    @Test
    fun withoutTheCameraThereIsAButtonToAllowIt() {
        var pressed = 0
        compose.setContent {
            NightTheme(FONTS) { CameraOff("Rustle needs the camera.", "Allow the camera", Modifier) { pressed++ } }
        }
        compose.onNodeWithText("Allow the camera").assertHeightIsAtLeast(48.dp).performClick()
        assertEquals(1, pressed)
    }

    @Test
    fun aPhotoOpensAndAnUnknownKindIsOnlySaved() {
        show()
        compose.onNodeWithText("Thomas Peeters").performClick()
        compose.onNodeWithText("bracket.stl").performClick()
        compose.onAllNodesWithText("Open").assertCountEquals(0)
        picture("file-unknown")
        compose.onNodeWithText("Save").assertHeightIsAtLeast(48.dp).performClick()
        compose.onNodeWithContentDescription("Back").performClick()
        compose.onNodeWithText("Sofie Maes").performClick()
        compose.onNodeWithText("lake.jpg").performClick()
        picture("file")
        compose.onNodeWithText("Open").performClick()
        compose.onAllNodesWithText("Share").assertCountEquals(0)
        assertEquals(listOf("save", "open"), asked.map { it.substringBefore(' ') })
        assertEquals(listOf("bracket.stl", "lake.jpg"), asked.map { it.substringAfterLast(' ') })
    }

    private fun openAccount(name: String) {
        show()
        compose.onNodeWithContentDescription("Folders").performClick()
        compose.onNodeWithText("Settings").performClick()
        compose.onNodeWithText("Accounts").performClick()
        compose.onNodeWithText(name).assertHeightIsAtLeast(48.dp).performClick()
    }

    @Test
    fun changingAnAccount() {
        openAccount("Work")
        compose.onNodeWithContentDescription("Teal").assertIsSelected().assertHeightIsAtLeast(48.dp)
        picture("account")
        compose.onNodeWithContentDescription("Sky").performClick()
        compose.onNodeWithContentDescription("Sky").assertIsSelected()
        compose.onNodeWithContentDescription("New password").performTextInput("wrong")
        compose.onNodeWithText("Sign in").performClick()
        compose.onNodeWithText("The server does not accept this address and password.").assertIsDisplayed()
        picture("account-refused")
        compose.onNodeWithText("Mail servers").performClick()
        compose.onNodeWithText("imap.work.example").assertIsDisplayed()
        compose.onNodeWithText("Check and save").assertHeightIsAtLeast(48.dp)
        picture("account-servers")
    }

    @Test
    fun removingAnAccountAsksFirst() {
        openAccount("Work")
        compose.onNodeWithText("Remove account").performClick()
        compose.onNodeWithText("Remove Work?").assertIsDisplayed()
        compose.onAllNodesWithContentDescription("New password").assertCountEquals(0)
        picture("account-remove")
        compose.onNodeWithText("Keep account").performClick()
        compose.onNodeWithText("Remove account").performClick()
        compose.onNodeWithText("Remove from this phone").performClick()
        compose.onNodeWithText("Work is removed from this phone.").assertIsDisplayed()
        compose.onNodeWithText("Home").assertIsDisplayed()
        compose.onAllNodesWithText("alex@work.example").assertCountEquals(0)
    }

    @Test
    fun anAccountFromTheBrowserHasNoPassword() {
        openAccount("Club")
        compose.onAllNodesWithContentDescription("New password").assertCountEquals(0)
        compose.onAllNodesWithText("Mail servers").assertCountEquals(0)
        picture("account-browser")
    }

    @Test
    fun signingInToGmailStartsWithTheKey() {
        show()
        compose.onNodeWithContentDescription("Folders").performClick()
        compose.onNodeWithText("Add account").performClick()
        compose.onNodeWithText("Gmail").performClick()
        compose.onNodeWithText("Google needs a key first").assertIsDisplayed()
        picture("sign-in-key")
        compose.onNodeWithText("Type it here").performClick()
        compose.onNodeWithContentDescription("Client id").performTextInput("made-up.example")
        compose.onNodeWithContentDescription("Client secret").performTextInput("x")
        compose.onNodeWithText("Save").assertHeightIsAtLeast(48.dp).performClick()
        compose.onNodeWithContentDescription("Mail address").performTextInput("sam@example.com")
        picture("sign-in-address")
        compose.onNodeWithText("Sign in with Google").performClick()
        compose.onNodeWithText("Finish in your browser").assertIsDisplayed()
        picture("sign-in-browser")
        compose.onNodeWithText("Cancel").performClick()
        compose.onNodeWithText("Sign in with Google").assertIsDisplayed()
    }

    @Test
    fun outlookHasNoAppPassword() {
        show()
        compose.onNodeWithContentDescription("Folders").performClick()
        compose.onNodeWithText("Add account").performClick()
        compose.onNodeWithText("Outlook").performClick()
        compose.onNodeWithText("Microsoft needs a key first").assertIsDisplayed()
        compose.onAllNodesWithText("Use an app password").assertCountEquals(0)
    }

    @Test
    fun aScamMailWarnsAndALyingLinkAsksFirst() {
        val sample = SampleCore(now.seconds)
        val core = object : MailCore by sample {
            override suspend fun open(mail: Long) = sample.open(mail).copy(scam = listOf("A link goes elsewhere."))

            override suspend fun checkLink(mail: Long, url: String) =
                LinkCheck(url, "pay-now.example", listOf("The mail shows another site."))
        }
        val model = show(core = core)
        compose.onNodeWithText("Kade & Co", substring = true).performClick()
        compose.onNodeWithText("Be careful: this mail looks like a scam").assertIsDisplayed()
        picture("scam")

        model.tapLink("https://pay-now.example/") { asked += "went $it" }
        compose.onNodeWithText("It really goes to").assertIsDisplayed()
        picture("link")
        compose.onNodeWithText("Don't open").performClick()
        compose.onNodeWithText("It really goes to").assertDoesNotExist()
        assertEquals(emptyList<String>(), asked)

        compose.onNodeWithText("Not a scam").performClick()
        compose.onNodeWithText("Be careful: this mail looks like a scam").assertDoesNotExist()
    }

    @Test
    fun aSignedOutAccountSaysSoAboveTheList() {
        val sample = SampleCore(now.seconds)
        val signedIn = mutableListOf<Long>()
        val core = object : MailCore by sample {
            override val accounts = sample.accounts.map { all ->
                all.mapIndexed { i, account ->
                    if (i == 0) account.copy(password = false, needsSignIn = true) else account
                }
            }

            override suspend fun signInAgain(account: Long) {
                signedIn += account
            }
        }
        show(core = core)
        compose.onNodeWithText("is signed out", substring = true).assertIsDisplayed()
        picture("signed-out")
        compose.onNodeWithText("Sign in").performClick()
        assertEquals(1, signedIn.size)
    }
}
