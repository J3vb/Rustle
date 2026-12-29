// Adding an account: the choices first, then the form for mail with an address and a password.
package com.j3vb.rustle.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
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
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.j3vb.rustle.AccountForm
import com.j3vb.rustle.AddAccount
import com.j3vb.rustle.ServerFields
import com.j3vb.rustle.core.Security

class ChoiceActions(
    val fromComputer: () -> Unit,
    val gmail: () -> Unit,
    val outlook: () -> Unit,
    val otherMail: () -> Unit,
    /** Null when there is nothing to go back to. */
    val back: (() -> Unit)?,
)

@Composable
fun ChooseAccountScreen(actions: ChoiceActions) = Column(
    Modifier.fillMaxSize().background(Night.ground).windowInsetsPadding(WindowInsets.safeDrawing),
) {
    Box(Modifier.height(56.dp).padding(horizontal = 4.dp), contentAlignment = Alignment.CenterStart) {
        if (actions.back != null) IconButton(Icons.back, "Back", onClick = actions.back)
    }
    Column(
        Modifier.weight(1f).verticalScroll(rememberScrollState()).padding(horizontal = 16.dp, vertical = 16.dp),
        Arrangement.spacedBy(10.dp),
    ) {
        Words("Add your mail", Modifier.semantics { heading() }, 26.sp, weight = FontWeight.SemiBold)
        Words("Where are your accounts now?", Modifier.padding(bottom = 18.dp), 15.sp, Night.muted)
        Choice(
            Icons.code, "From Rustle on your computer", "Scan a code and everything comes over",
            actions.fromComputer, main = true,
        )
        Spacer(Modifier.height(10.dp))
        Choice(Icons.mail, "Gmail", "Sign in in your browser", actions.gmail)
        Choice(Icons.mail, "Outlook", "Sign in in your browser", actions.outlook)
        Choice(Icons.server, "Other mail", "With your address and password (IMAP)", actions.otherMail)
    }
    Words("Your mail stays on this phone, encrypted.", Modifier.padding(16.dp, 8.dp, 16.dp, 24.dp), 13.sp, Night.muted)
}

@Composable
internal fun Choice(icon: ImageVector, title: String, about: String, onClick: () -> Unit, main: Boolean = false) = Row(
    Modifier
        .fillMaxWidth()
        .clip(PANEL)
        .background(if (main) Night.accentSoft else Night.panel)
        .border(1.dp, if (main) Night.accent else Night.border, PANEL)
        .clickable(role = Role.Button, onClick = onClick)
        .heightIn(min = 72.dp)
        .padding(horizontal = 14.dp, vertical = 12.dp),
    Arrangement.spacedBy(14.dp),
    Alignment.CenterVertically,
) {
    Icon(icon, null, Modifier.size(24.dp), if (main) Night.accent else Night.text)
    Column(Modifier.weight(1f), Arrangement.spacedBy(3.dp)) {
        Words(title, size = 15.sp, weight = FontWeight.SemiBold)
        Words(about, size = 13.sp, color = if (main) Night.text else Night.muted)
    }
    Icon(Icons.right, null, Modifier.size(16.dp), Night.muted)
}

@Composable
fun AccountFormScreen(form: AccountForm, actions: AddAccount) = Column(
    Modifier.fillMaxSize().background(Night.ground),
) {
    TopBar {
        IconButton(Icons.back, "Back", onClick = actions::back)
        val title = if (form.appPassword) "Gmail" else "Other mail"
        Words(title, Modifier.weight(1f).semantics { heading() }, 17.sp, weight = FontWeight.SemiBold, lines = 1)
    }
    Column(
        Modifier
            .weight(1f)
            // The keyboard is part of these insets, so the button stays above it.
            .windowInsetsPadding(
                WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal + WindowInsetsSides.Bottom),
            ),
    ) {
        Column(
            Modifier.weight(1f).verticalScroll(rememberScrollState()).padding(horizontal = 16.dp, vertical = 18.dp),
            Arrangement.spacedBy(16.dp),
        ) {
            Field("Mail address", form.address, actions::address, KeyboardType.Email, !form.busy)
            val password = if (form.appPassword) "App password" else "Password"
            Field(password, form.password, actions::password, KeyboardType.Password, !form.busy)
            if (form.appPassword) {
                Words(
                    "Make one at myaccount.google.com/apppasswords. Your normal password does not work here.",
                    size = 13.sp, color = Night.muted, lineHeight = 19.sp,
                )
            }
            Field("Your name", form.name, actions::name, enabled = !form.busy)
            when {
                form.editing -> {
                    ServerForm("Incoming server", form.incoming, !form.busy, actions::incoming)
                    ServerForm("Outgoing server", form.outgoing, !form.busy, actions::outgoing)
                }
                form.found -> ServersFound(form, actions::editServers)
            }
        }
        if (form.error != null) {
            Problem(form.error, Modifier.padding(16.dp, 8.dp))
        }
        CheckButton(form.busy, "Check and add", actions::check)
    }
}

@Composable
internal fun Problem(text: String, modifier: Modifier = Modifier) =
    Words(text, modifier.semantics { liveRegion = LiveRegionMode.Polite }, color = Night.error)

@Composable
internal fun CheckButton(busy: Boolean, text: String, onClick: () -> Unit) = Box(
    Modifier
        .padding(16.dp, 8.dp, 16.dp, 16.dp)
        .fillMaxWidth()
        .clip(PANEL)
        .background(if (busy) Night.bar else Night.accent)
        .clickable(!busy, role = Role.Button, onClick = onClick)
        .heightIn(min = 52.dp),
    contentAlignment = Alignment.Center,
) {
    Words(
        if (busy) "Checking…" else text,
        size = 15.sp, color = if (busy) Night.muted else Night.ground, weight = FontWeight.SemiBold,
    )
}

@Composable
private fun ServersFound(form: AccountForm, onChange: () -> Unit) = Column(
    Modifier.fillMaxWidth().clip(PANEL).background(Night.panel).border(1.dp, Night.border, PANEL),
) {
    Row(
        Modifier.fillMaxWidth().lineBelow(Night.border).padding(start = 12.dp),
        Arrangement.spacedBy(8.dp),
        Alignment.CenterVertically,
    ) {
        Dot(Night.ok)
        Words("Servers found", Modifier.weight(1f), 13.sp)
        Box(
            Modifier
                .clickable(role = Role.Button, onClick = onChange)
                .heightIn(min = 48.dp)
                .padding(horizontal = 12.dp),
            contentAlignment = Alignment.Center,
        ) {
            Box(
                Modifier.heightIn(min = 32.dp).border(1.dp, Night.border, FIELD).padding(horizontal = 10.dp),
                contentAlignment = Alignment.Center,
            ) {
                Words("Change", size = 13.sp, lines = 1)
            }
        }
    }
    ServerFound("Incoming", form.incoming)
    ServerFound("Outgoing", form.outgoing)
}

@Composable
private fun ServerFound(label: String, server: ServerFields) = Row(
    Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 10.dp),
    Arrangement.spacedBy(10.dp),
    Alignment.CenterVertically,
) {
    Column(Modifier.weight(1f), Arrangement.spacedBy(3.dp)) {
        Words(label, size = 13.sp, color = Night.muted)
        Words(server.host)
    }
    Mono("${server.port} · ${server.security.label()}")
}

@Composable
internal fun ServerForm(title: String, server: ServerFields, enabled: Boolean, onChange: (ServerFields) -> Unit) =
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Field(title, server.host, { onChange(server.copy(host = it)) }, KeyboardType.Uri, enabled)
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.Bottom) {
            Field(
                "Port", server.port, { onChange(server.copy(port = it)) }, KeyboardType.Number, enabled,
                Modifier.weight(1f), spoken = "$title, port",
            )
            Row(Modifier.selectableGroup(), Arrangement.spacedBy(8.dp)) {
                for (security in Security.entries) {
                    Chip(security.label(), security == server.security) {
                        if (enabled) onChange(server.copy(security = security))
                    }
                }
            }
        }
    }

/**
 * What is typed is kept here as well: the way through the model takes a moment, and a field that waits for it
 * loses letters. The model never changes a field that is on the screen.
 */
@Composable
internal fun Field(
    label: String,
    value: String,
    onChange: (String) -> Unit,
    keyboard: KeyboardType = KeyboardType.Text,
    enabled: Boolean = true,
    modifier: Modifier = Modifier,
    spoken: String = label,
    /** Stands in the field while it is empty. */
    hint: String = "",
    /** More than one makes it a box that takes Enter. */
    lines: Int = 1,
) = Column(modifier, Arrangement.spacedBy(6.dp)) {
    var text by remember { mutableStateOf(value) }
    Words(label, Modifier.clearAndSetSemantics {}, 13.sp, Night.muted)
    BasicTextField(
        text,
        {
            text = it
            onChange(it)
        },
        Modifier.fillMaxWidth().semantics { contentDescription = spoken },
        enabled = enabled,
        singleLine = lines == 1,
        minLines = lines,
        textStyle = TextStyle(if (enabled) Night.text else Night.muted, 15.sp, fontFamily = LocalFonts.current.text),
        cursorBrush = SolidColor(Night.accent),
        keyboardOptions = KeyboardOptions(keyboardType = keyboard),
        visualTransformation =
            if (keyboard == KeyboardType.Password) PasswordVisualTransformation() else VisualTransformation.None,
        decorationBox = { field ->
            Box(
                Modifier
                    .clip(FIELD)
                    .background(Night.panel)
                    .border(1.dp, Night.fieldBorder, FIELD)
                    .heightIn(min = 48.dp)
                    .padding(horizontal = 12.dp, vertical = 8.dp),
                contentAlignment = if (lines == 1) Alignment.CenterStart else Alignment.TopStart,
            ) {
                if (text.isEmpty()) Words(hint, Modifier.clearAndSetSemantics {}, 15.sp, Night.muted, lines = 1)
                field()
            }
        },
    )
}

private val PANEL = RoundedCornerShape(8.dp)
private val FIELD = RoundedCornerShape(6.dp)
