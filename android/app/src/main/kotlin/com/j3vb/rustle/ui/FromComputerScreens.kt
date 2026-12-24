// Getting the accounts from the computer: the camera, the six digits, and how it ended.
package com.j3vb.rustle.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.j3vb.rustle.MoveStep
import com.j3vb.rustle.core.Moved

/** Shows the camera and gives the text of every code it sees. */
typealias Camera = @Composable (onRead: (String) -> Unit, Modifier) -> Unit

class MoveActions(
    val read: (String) -> Unit,
    val scanAgain: () -> Unit,
    val byHand: () -> Unit,
    val back: () -> Unit,
    /** The accounts are there: go to the mail. */
    val ready: () -> Unit,
)

@Composable
fun FromComputerScreen(step: MoveStep, actions: MoveActions, camera: Camera) =
    Column(Modifier.fillMaxSize().background(Night.ground)) {
        TopBar {
            IconButton(Icons.back, "Back", onClick = actions.back)
            val title = Modifier.weight(1f).semantics { heading() }
            Words("Get accounts", title, 17.sp, weight = FontWeight.SemiBold, lines = 1)
        }
        Column(
            Modifier
                .weight(1f)
                .windowInsetsPadding(
                    WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal + WindowInsetsSides.Bottom),
                ),
        ) {
            Column(
                Modifier.weight(1f).verticalScroll(rememberScrollState()).padding(horizontal = 20.dp, vertical = 24.dp),
                Arrangement.spacedBy(20.dp),
            ) {
                when (step) {
                    MoveStep.Scan -> Scan(actions.read, camera)
                    MoveStep.Connect -> Panel { Muted("Connecting to your computer…") }
                    is MoveStep.Compare -> Compare(step.code)
                    is MoveStep.Done -> Result(step.moved)
                    is MoveStep.Failed -> Panel {
                        Title("The accounts did not come over")
                        Muted(step.why)
                    }
                }
            }
            when (step) {
                MoveStep.Scan -> Plain("Add an account by hand instead", actions.byHand)
                is MoveStep.Failed -> Main("Scan again", actions.scanAgain)
                is MoveStep.Done ->
                    if (step.moved.added > 0) Main("Go to your mail", actions.ready)
                    else Main("Scan again", actions.scanAgain)
                else -> Unit
            }
        }
    }

@Composable
private fun Scan(onRead: (String) -> Unit, camera: Camera) {
    Words(
        "On your computer, open Rustle and go to Settings > Accounts and folders > Set up your phone.",
        lineHeight = 21.sp,
    )
    camera(onRead, Modifier.fillMaxWidth().height(340.dp).clip(CARD).background(DARK))
    Row(horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
        Icon(Icons.pictures, null, Modifier.size(18.dp), Night.accent)
        Words("The phone and computer must be on the same Wi-Fi.", size = 13.sp, color = Night.muted)
    }
}

@Composable
private fun Compare(code: String) {
    Panel {
        Muted("Your computer shows the same code?")
        Text(
            code,
            // Read out as six digits, not as a number.
            Modifier.semantics { contentDescription = code.filter(Char::isDigit).toList().joinToString(" ") },
            textAlign = TextAlign.Center,
            style = TextStyle(Night.accent, 36.sp, fontFamily = LocalFonts.current.mono, letterSpacing = 5.sp),
        )
        Muted("Press Confirm on your computer. If the code is different, press Cancel there.")
    }
    Words(
        "Passwords and sign-ins are stored in this phone's security chip. Mail is fetched fresh, nothing is copied.",
        size = 13.sp, color = Night.muted, lineHeight = 19.sp,
    )
}

@Composable
private fun Result(moved: Moved) {
    Panel {
        when (moved.added) {
            0 -> Title("No accounts came over")
            1 -> Title("1 account came over")
            else -> Title("${moved.added} accounts came over")
        }
        if (moved.added > 0) Muted("Rustle is getting your mail now.")
    }
    if (moved.missed.isNotEmpty()) {
        Words("Did not come over", Modifier.semantics { heading() }, 13.sp, Night.muted)
        for (line in moved.missed) {
            Row(horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
                Dot(Night.error)
                Words(line, lineHeight = 20.sp)
            }
        }
    }
}

/** Read out by a screen reader when it appears, because it comes without a tap. */
@Composable
private fun Panel(content: @Composable ColumnScope.() -> Unit) = Column(
    Modifier
        .fillMaxWidth()
        .background(Night.panel, CARD)
        .border(1.dp, Night.border, CARD)
        .padding(22.dp)
        .semantics { liveRegion = LiveRegionMode.Polite },
    Arrangement.spacedBy(10.dp),
    Alignment.CenterHorizontally,
    content,
)

@Composable
private fun Title(text: String) =
    Words(text, Modifier.semantics { heading() }, 17.sp, weight = FontWeight.SemiBold, align = TextAlign.Center)

@Composable
private fun Muted(text: String) =
    Words(text, size = 13.sp, color = Night.muted, lineHeight = 19.sp, align = TextAlign.Center)

@Composable
private fun Main(text: String, onClick: () -> Unit) =
    WideButton(text, Night.accent, Night.accent, Night.ground, onClick)

@Composable
private fun Plain(text: String, onClick: () -> Unit) =
    WideButton(text, Color.Transparent, Night.border, Night.text, onClick)

@Composable
private fun WideButton(text: String, fill: Color, edge: Color, letters: Color, onClick: () -> Unit) = Box(
    Modifier
        .padding(20.dp, 8.dp, 20.dp, 20.dp)
        .fillMaxWidth()
        .clip(BUTTON)
        .background(fill)
        .border(1.dp, edge, BUTTON)
        .clickable(role = Role.Button, onClick = onClick)
        .heightIn(min = 48.dp)
        .padding(horizontal = 12.dp, vertical = 8.dp),
    contentAlignment = Alignment.Center,
) { Words(text, color = letters, weight = FontWeight.SemiBold, align = TextAlign.Center) }

/** The frame to hold the code in. It goes over the picture of the camera. */
@Composable
fun CodeFrame(modifier: Modifier = Modifier) =
    Box(modifier.size(220.dp).border(3.dp, Night.accent, RoundedCornerShape(16.dp)))

/** In the place of the camera when it can not be used: why, and what helps. */
@Composable
fun CameraOff(why: String, button: String, modifier: Modifier, onClick: () -> Unit) = Column(
    modifier.padding(horizontal = 20.dp),
    Arrangement.spacedBy(16.dp, Alignment.CenterVertically),
    Alignment.CenterHorizontally,
) {
    Words(why, align = TextAlign.Center, lineHeight = 21.sp)
    Box(
        Modifier
            .clip(BUTTON)
            .border(1.dp, Night.accent, BUTTON)
            .clickable(role = Role.Button, onClick = onClick)
            .heightIn(min = 48.dp)
            .padding(horizontal = 16.dp),
        contentAlignment = Alignment.Center,
    ) { Words(button, color = Night.accent, weight = FontWeight.SemiBold) }
}

private val CARD = RoundedCornerShape(12.dp)
private val BUTTON = RoundedCornerShape(8.dp)
private val DARK = Color(0xFF0E0F12)
