// The page of one account, its servers, and the question before it goes.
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
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.j3vb.rustle.EditAccount
import com.j3vb.rustle.EditForm
import com.j3vb.rustle.core.Account
import com.j3vb.rustle.core.AccountColour

@Composable
fun AccountScreen(
    account: Account,
    form: EditForm,
    actions: EditAccount,
    /** The browser is open for this account. */
    waiting: Boolean = false,
    signInAgain: () -> Unit = {},
) = Box(Modifier.fillMaxSize()) {
    // The page behind the question is not there for a screen reader.
    Page(account.name, actions::back, if (form.asking) Modifier.clearAndSetSemantics {} else Modifier) {
        Card {
            Field("Your name", form.name, actions::name, modifier = Modifier.padding(16.dp, 14.dp, 16.dp, 16.dp))
        }
        Note("People see this name on the mail you send.")
        Card {
            Field(
                "Signature", form.signature, actions::signature,
                modifier = Modifier.padding(16.dp, 14.dp, 16.dp, 16.dp), lines = 3,
            )
        }
        Note("Goes under every new mail from this account.")
        Card { Colours(account.colour, actions::colour) }
        if (account.password) {
            Card {
                Password(form, actions)
                if (account.servers != null) {
                    Box(Modifier.lineAbove(Night.rowBorder)) {
                        Tap("Mail servers", Icons.right, actions::openServers)
                    }
                }
            }
        } else {
            Card {
                Column(Modifier.padding(16.dp, 14.dp, 16.dp, 16.dp), Arrangement.spacedBy(10.dp)) {
                    Words("This account signs in with Google or Microsoft.")
                    val text = if (waiting) "Waiting for the browser…" else "Sign in again"
                    Answer(text, Night.accent, Color.Transparent, Night.accent, true, signInAgain)
                }
            }
        }
        Card {
            Line(Modifier.clickable(!form.busy, role = Role.Button, onClick = actions::askToRemove)) {
                Icon(Icons.delete, null, Modifier.size(20.dp), Night.error)
                Words("Remove account", Modifier.weight(1f), 15.sp, Night.error)
            }
        }
        Note("Your mail stays on the server.")
    }
    if (form.asking) RemoveQuestion(account, form, actions)
}

@Composable
private fun Password(form: EditForm, actions: EditAccount) = Column(
    Modifier.padding(16.dp, 14.dp, 16.dp, 16.dp),
    Arrangement.spacedBy(10.dp),
) {
    Row(horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.Bottom) {
        key(form.signedIn) {
            Field(
                "New password", form.password, actions::password, KeyboardType.Password, !form.busy,
                Modifier.weight(1f), hint = "Only when it changed",
            )
        }
        Box(
            Modifier
                .clip(BUTTON)
                .background(Night.bar)
                .border(1.dp, Night.fieldBorder, BUTTON)
                .clickable(!form.busy, role = Role.Button, onClick = actions::signIn)
                .heightIn(min = 48.dp)
                .padding(horizontal = 16.dp),
            contentAlignment = Alignment.Center,
        ) {
            Words(
                if (form.busy) "Checking…" else "Sign in",
                color = if (form.busy) Night.muted else Night.text, weight = FontWeight.SemiBold, lines = 1,
            )
        }
    }
    if (form.error != null && !form.asking) Problem(form.error)
}

@Composable
private fun Colours(chosen: AccountColour, onChoose: (AccountColour) -> Unit) =
    Column(Modifier.fillMaxWidth().padding(16.dp, 14.dp, 16.dp, 10.dp).selectableGroup()) {
        Words("Colour", Modifier.padding(bottom = 6.dp), 13.sp, Night.muted)
        for (five in AccountColour.entries.chunked(5)) {
            Row(Modifier.fillMaxWidth(), Arrangement.SpaceAround) {
                for (colour in five) {
                    val on = colour == chosen
                    Box(
                        Modifier
                            .size(48.dp)
                            .selectable(on, role = Role.RadioButton) { onChoose(colour) }
                            .semantics { contentDescription = colour.name },
                        contentAlignment = Alignment.Center,
                    ) {
                        if (on) Box(Modifier.size(38.dp).border(2.dp, Night.text, CircleShape))
                        Box(Modifier.size(28.dp).background(colour.tint(), CircleShape))
                    }
                }
            }
        }
    }

@Composable
private fun RemoveQuestion(account: Account, form: EditForm, actions: EditAccount) =
    Sheet(null, actions::back, name = "Remove ${account.name}?") {
        Words(
            "Remove ${account.name}?",
            Modifier.padding(top = 16.dp, bottom = 10.dp).semantics { heading() },
            18.sp, weight = FontWeight.SemiBold,
        )
        Words(
            "This takes ${account.address} and its mail off this phone. The mail stays on the server.\n\n" +
                "Drafts that are only on this phone and mail that was not sent yet are lost.",
            Modifier.padding(bottom = 18.dp), color = Night.muted, lineHeight = 21.sp,
        )
        if (form.error != null) Problem(form.error, Modifier.padding(bottom = 14.dp))
        Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Answer("Keep account", Night.ground, Night.accent, Night.accent, !form.busy, actions::keep)
            val remove = if (form.busy) "Removing…" else "Remove from this phone"
            Answer(remove, Night.error, Color.Transparent, Night.error, !form.busy, actions::remove)
        }
    }

@Composable
internal fun Answer(text: String, letters: Color, fill: Color, edge: Color, enabled: Boolean, onClick: () -> Unit) =
    Box(
        Modifier
            .fillMaxWidth()
            .clip(BUTTON)
            .background(fill)
            .border(1.dp, edge, BUTTON)
            .clickable(enabled, role = Role.Button, onClick = onClick)
            .heightIn(min = 50.dp)
            .padding(horizontal = 12.dp, vertical = 8.dp),
        contentAlignment = Alignment.Center,
    ) { Words(text, size = 15.sp, color = letters, weight = FontWeight.SemiBold) }

@Composable
fun AccountServersScreen(form: EditForm, actions: EditAccount) {
    val servers = form.servers ?: return
    Page("Mail servers", actions::back, end = {
        if (form.error != null) Problem(form.error, Modifier.padding(16.dp, 8.dp))
        CheckButton(form.busy, "Check and save", actions::signIn)
    }) {
        Column(Modifier.padding(horizontal = 16.dp, vertical = 18.dp), Arrangement.spacedBy(16.dp)) {
            ServerForm("Incoming server", servers.incoming, !form.busy, actions::incoming)
            ServerForm("Outgoing server", servers.outgoing, !form.busy, actions::outgoing)
            Field("Password", form.password, actions::password, KeyboardType.Password, !form.busy)
            Words(
                "Rustle keeps the servers only when signing in works. With another incoming server it gets all " +
                    "mail again and forgets which mail you snoozed.",
                size = 13.sp, color = Night.muted, lineHeight = 19.sp,
            )
        }
    }
}

/** [end] stays in sight, above the keyboard. */
@Composable
internal fun Page(
    title: String,
    onBack: () -> Unit,
    modifier: Modifier = Modifier,
    end: @Composable () -> Unit = {},
    content: @Composable ColumnScope.() -> Unit,
) = Column(modifier.fillMaxSize().background(Night.ground)) {
    TopBar {
        IconButton(Icons.back, "Back", onClick = onBack)
        Words(title, Modifier.weight(1f).semantics { heading() }, 17.sp, weight = FontWeight.SemiBold, lines = 1)
    }
    Column(
        Modifier
            .weight(1f)
            .windowInsetsPadding(
                WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal + WindowInsetsSides.Bottom),
            ),
    ) {
        Column(Modifier.weight(1f).verticalScroll(rememberScrollState()).padding(bottom = 18.dp), content = content)
        end()
    }
}

private val BUTTON = RoundedCornerShape(8.dp)
