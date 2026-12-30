// Settings: the groups, and behind each of them its own choices.
package com.j3vb.rustle.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.j3vb.rustle.LockAfter
import com.j3vb.rustle.MarkRead
import com.j3vb.rustle.Settings
import com.j3vb.rustle.SettingsModel
import com.j3vb.rustle.SettingsPage
import com.j3vb.rustle.SwipeAction
import com.j3vb.rustle.PreviewLines
import com.j3vb.rustle.Theme
import com.j3vb.rustle.UndoSend
import com.j3vb.rustle.TextSize
import com.j3vb.rustle.Update
import com.j3vb.rustle.core.Account

/** What the phone knows and the screens do not. */
class AboutApp(
    val version: String,
    /** The phone asks who this is, and only then goes on. */
    val confirm: (then: () -> Unit) -> Unit = { it() },
    val openLink: (String) -> Unit,
    /** Hands the downloaded version to Android. */
    val install: () -> Unit = {},
    val shareLogs: () -> Unit = {},
    val saveLogs: () -> Unit = {},
)

internal const val WEBSITE = "https://github.com/J3vb/Rustle"

class AccountListActions(val open: (Account) -> Unit, val add: () -> Unit)

@Composable
fun SettingsScreen(
    page: SettingsPage,
    settings: Settings,
    accounts: List<Account>,
    about: AboutApp,
    model: SettingsModel,
    list: AccountListActions,
    update: Update,
    updates: UpdateActions,
    check: () -> Unit,
) = Column(Modifier.fillMaxSize().background(Night.ground)) {
    TopBar {
        IconButton(Icons.back, "Back", onClick = model::back)
        val title = Modifier.weight(1f).semantics { heading() }
        Words(page.title(), title, 17.sp, weight = FontWeight.SemiBold, lines = 1)
    }
    Column(
        Modifier
            .weight(1f)
            .verticalScroll(rememberScrollState())
            .windowInsetsPadding(
                WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal + WindowInsetsSides.Bottom),
            ),
    ) {
        when (page) {
            SettingsPage.Groups -> Groups(accounts, model::open)
            SettingsPage.Reading -> {
                Card { Choices("Text size", TextSize.entries, settings.textSize, TextSize::label, model::textSize) }
                Card { Choices("Colours", Theme.entries, settings.theme, Theme::label, model::theme) }
                Card {
                    val all = PreviewLines.entries
                    Choices("Text in the list", all, settings.preview, PreviewLines::label, model::preview)
                }
                Note("The first words of each mail, under its subject. Mail that is not on the phone yet shows none.")
            }
            SettingsPage.Mail -> {
                Card { Switch("New mail notifications", settings.notifications, model::notifications) }
                Note("Looks for mail about every 15 minutes, also when Rustle is closed.")
                Card { Choices("Undo send", UndoSend.entries, settings.undoSend, UndoSend::label, model::undoSend) }
                Note("A sent mail waits this long. You can still take it back.")
                Card {
                    Choices("Mark as read", MarkRead.entries, settings.markRead, MarkRead::label, model::markRead)
                }
                Card {
                    val all = SwipeAction.entries
                    Choices("Swipe right", all, settings.swipeRight, SwipeAction::label, model::swipeRight)
                    Choices("Swipe left", all, settings.swipeLeft, SwipeAction::label, model::swipeLeft)
                }
                Note("What happens when you slide a mail in the list to the side.")
            }
            SettingsPage.Privacy -> {
                Card {
                    Switch("Lock with your fingerprint", settings.lock) { on ->
                        // First see that it works, or the mail would be behind a door that does not open.
                        if (on) about.confirm { model.lock(true) } else model.lock(false)
                    }
                    if (settings.lock) {
                        Choices("Lock again", LockAfter.entries, settings.lockAfter, LockAfter::label, model::lockAfter)
                    }
                }
                Note(
                    if (settings.lock) {
                        "Counts from when you leave Rustle. Your face or the PIN of the phone works too. " +
                            "While this is on, the list of open apps does not show your mail."
                    } else {
                        "Your face or the PIN of the phone works too."
                    },
                )
                Card { Switch("Always show web pictures", settings.alwaysShowPictures, model::alwaysShowPictures) }
                Note(
                    "The sender can see that you opened the mail when its pictures load. " +
                        "Mail in Junk always asks first.",
                )
            }
            SettingsPage.Accounts -> {
                if (accounts.isNotEmpty()) {
                    Card { accounts.forEachIndexed { i, it -> AccountLine(it, i > 0, list.open) } }
                }
                Card { Tap("Add account", Icons.add, list.add) }
            }
            SettingsPage.Help -> {
                AboutCard(about.version, update, check, updates)
                Card {
                    Words("Look for updates", Modifier.padding(start = 16.dp, end = 16.dp, top = 14.dp), 15.sp)
                    Row(Modifier.padding(horizontal = 16.dp, vertical = 4.dp).selectableGroup(), Arrangement.spacedBy(8.dp)) {
                        Chip("Once a day", settings.updatesByThemselves, Role.RadioButton) {
                            model.updatesByThemselves(true)
                        }
                        Chip("Only when I ask", !settings.updatesByThemselves, Role.RadioButton) {
                            model.updatesByThemselves(false)
                        }
                    }
                }
                LogsCard(about.shareLogs, about.saveLogs)
                Card {
                    Tap("Rustle on the web", Icons.right) { about.openLink(WEBSITE) }
                    Tap("Report a problem", Icons.right) { about.openLink("$WEBSITE/issues") }
                }
            }
        }
    }
}

private fun SettingsPage.title() = when (this) {
    SettingsPage.Groups -> "Settings"
    SettingsPage.Reading -> "Reading"
    SettingsPage.Mail -> "Mail"
    SettingsPage.Privacy -> "Privacy and security"
    SettingsPage.Accounts -> "Accounts"
    SettingsPage.Help -> "Help"
}

private fun TextSize.label() = when (this) {
    TextSize.Small -> "Small"
    TextSize.Normal -> "Normal"
    TextSize.Large -> "Large"
    TextSize.ExtraLarge -> "Extra large"
}

private fun UndoSend.label() = if (this == UndoSend.Off) "Off" else "$seconds s"

private fun Theme.label() = when (this) {
    Theme.Dark -> "Dark"
    Theme.Light -> "Light"
    Theme.Phone -> "Like the phone"
}

private fun PreviewLines.label() = when (this) {
    PreviewLines.Off -> "Off"
    PreviewLines.One -> "1 line"
    PreviewLines.Two -> "2 lines"
}

private fun LockAfter.label() = when (this) {
    LockAfter.AtOnce -> "At once"
    LockAfter.OneMinute -> "After 1 minute"
    LockAfter.FiveMinutes -> "After 5 minutes"
    LockAfter.FifteenMinutes -> "After 15 minutes"
}

private fun SwipeAction.label() = when (this) {
    SwipeAction.Archive -> "Archive"
    SwipeAction.Delete -> "Delete"
    SwipeAction.Read -> "Read or unread"
    SwipeAction.Flag -> "Flag"
    SwipeAction.Move -> "Move"
    SwipeAction.Snooze -> "Snooze"
    SwipeAction.Nothing -> "Nothing"
}

private fun MarkRead.label() = when (this) {
    MarkRead.AtOnce -> "At once"
    MarkRead.AfterAMoment -> "After 2 seconds"
}

@Composable
private fun Groups(accounts: List<Account>, onOpen: (SettingsPage) -> Unit) {
    val names = accounts.joinToString { it.name }.ifEmpty { "Add your mail" }
    Group(Icons.text, Night.blue, SettingsPage.Reading, "Text size, colours, the list", onOpen)
    Group(Icons.mail, Night.green, SettingsPage.Mail, "Notifications, swiping, marking as read", onOpen)
    Group(Icons.lock, Night.accent, SettingsPage.Privacy, "Fingerprint lock, web pictures", onOpen)
    Group(Icons.person, Night.purple, SettingsPage.Accounts, names, onOpen)
    Group(Icons.help, Night.muted, SettingsPage.Help, "Version, updates, report a problem", onOpen)
}

@Composable
private fun Group(icon: ImageVector, tint: Color, page: SettingsPage, about: String, onOpen: (SettingsPage) -> Unit) =
    Row(
        Modifier
            .fillMaxWidth()
            .lineBelow(Night.rowBorder)
            .clickable(role = Role.Button) { onOpen(page) }
            .heightIn(min = 72.dp)
            .padding(horizontal = 16.dp, vertical = 10.dp),
        Arrangement.spacedBy(16.dp),
        Alignment.CenterVertically,
    ) {
        Icon(icon, null, Modifier.size(22.dp), tint)
        Column(Modifier.weight(1f), Arrangement.spacedBy(3.dp)) {
            Words(page.title(), size = 15.sp, weight = FontWeight.SemiBold)
            Words(about, size = 13.sp, color = Night.muted, lines = 1)
        }
        Icon(Icons.right, null, Modifier.size(16.dp), Night.muted)
    }

private val CARD = RoundedCornerShape(10.dp)

@Composable
internal fun Card(content: @Composable ColumnScope.() -> Unit) = Column(
    Modifier
        .padding(start = 12.dp, end = 12.dp, top = 18.dp)
        .fillMaxWidth()
        .clip(CARD)
        .background(Night.panel)
        .border(1.dp, Night.border, CARD),
    content = content,
)

@Composable
internal fun Note(text: String) =
    Words(text, Modifier.padding(horizontal = 28.dp, vertical = 10.dp), 13.sp, Night.muted)

@Composable
internal fun Line(modifier: Modifier = Modifier, content: @Composable RowScope.() -> Unit) = Row(
    modifier.fillMaxWidth().heightIn(min = 52.dp).padding(horizontal = 16.dp, vertical = 6.dp),
    Arrangement.spacedBy(12.dp),
    Alignment.CenterVertically,
    content,
)

@Composable
internal fun Tap(text: String, icon: ImageVector, onClick: () -> Unit) =
    Line(Modifier.clickable(role = Role.Button, onClick = onClick)) {
        Words(text, Modifier.weight(1f), 15.sp)
        Icon(icon, null, Modifier.size(16.dp), Night.muted)
    }

@Composable
private fun AccountLine(account: Account, line: Boolean, onOpen: (Account) -> Unit) =
    Line(
        (if (line) Modifier.lineAbove(Night.rowBorder) else Modifier)
            .clickable(role = Role.Button) { onOpen(account) },
    ) {
        Box(Modifier.size(10.dp).background(account.colour.tint(), CircleShape))
        Column(Modifier.weight(1f), Arrangement.spacedBy(2.dp)) {
            Words(account.name, size = 15.sp, lines = 1)
            Mono(account.address)
        }
        Icon(Icons.right, null, Modifier.size(16.dp), Night.muted)
    }

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun <T> Choices(title: String, all: List<T>, chosen: T, label: (T) -> String, onChoose: (T) -> Unit) =
    Column(Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, top = 14.dp, bottom = 6.dp)) {
        Words(title, size = 15.sp)
        FlowRow(Modifier.selectableGroup(), Arrangement.spacedBy(8.dp)) {
            for (one in all) Chip(label(one), one == chosen) { onChoose(one) }
        }
    }

@Composable
private fun Switch(text: String, on: Boolean, onChange: (Boolean) -> Unit) =
    Line(Modifier.toggleable(on, role = Role.Switch, onValueChange = onChange)) {
        Words(text, Modifier.weight(1f), 15.sp)
        Box(
            Modifier
                .size(44.dp, 26.dp)
                .background(if (on) Night.accent else Night.fieldBorder, CircleShape)
                .padding(3.dp),
            contentAlignment = if (on) Alignment.CenterEnd else Alignment.CenterStart,
        ) {
            Box(Modifier.size(20.dp).background(if (on) Night.ground else Night.muted, CircleShape))
        }
    }
