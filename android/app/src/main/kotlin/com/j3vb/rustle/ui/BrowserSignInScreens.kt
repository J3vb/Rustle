// Signing in to Gmail or Outlook: the key, the address, and the wait for the browser.
package com.j3vb.rustle.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.j3vb.rustle.BrowserSignIn
import com.j3vb.rustle.SignInForm
import com.j3vb.rustle.SignInStep
import com.j3vb.rustle.core.SignInProvider

/** Where the key can come from. */
class KeyWays(
    val computer: () -> Unit,
    val type: () -> Unit,
    /** Gmail only: no key at all. */
    val appPassword: () -> Unit,
    /** The page that says how to make a key. */
    val help: () -> Unit,
)

private val SignInProvider.maker get() = name

@Composable
fun BrowserSignInScreen(form: SignInForm, actions: BrowserSignIn, ways: KeyWays) {
    val title = if (form.with == SignInProvider.Google) "Gmail" else "Outlook"
    when (form.step) {
        SignInStep.Looking -> Page(title, actions::back) {
            if (form.error != null) Problem(form.error, Modifier.padding(16.dp, 18.dp))
        }
        SignInStep.NeedsKey -> Page(title, actions::back) { NeedsKey(form.with, ways) }
        SignInStep.TypeKey -> Page(title, actions::back, end = {
            if (form.error != null) Problem(form.error, Modifier.padding(16.dp, 8.dp))
            Buttons {
                Main("Save", onClick = actions::saveKey)
                Quiet("How do I make a key?", ways.help)
            }
        }) { TypeKey(form, actions) }
        SignInStep.Address -> Page(title, actions::back, end = {
            if (form.error != null) Problem(form.error, Modifier.padding(16.dp, 8.dp))
            Buttons {
                Main("Sign in with ${form.with.maker}", opens = true, onClick = actions::openBrowser)
                // A wrong key only shows once the browser is open.
                if (form.error != null) Quiet("Change the key", ways.type)
            }
        }) { Address(form, actions) }
        SignInStep.Browser -> Page(title, actions::back, end = {
            Buttons {
                Second("Open the browser again", actions::openBrowser)
                Quiet("Cancel") { actions.back() }
            }
        }) { InBrowser(form.address.trim()) }
    }
}

@Composable
private fun NeedsKey(with: SignInProvider, ways: KeyWays) = Fields {
    Words(
        "${with.maker} needs a key first", Modifier.semantics { heading() }, 22.sp, weight = FontWeight.SemiBold,
    )
    Words(
        "Rustle signs in with a key of your own, so your mail does not go through anyone else. You need it once.",
        color = Night.muted, lineHeight = 21.sp,
    )
    Choice(
        Icons.code, "Get it from your computer", "Scan a code and your accounts come too", ways.computer, main = true,
    )
    if (with == SignInProvider.Google) {
        Choice(Icons.key, "Type it here", "Client id and secret from Google", ways.type)
        Choice(Icons.mail, "Use an app password", "No key needed, only a password from Google", ways.appPassword)
    } else {
        Choice(Icons.key, "Type it here", "Client id from Microsoft", ways.type)
    }
}

@Composable
private fun TypeKey(form: SignInForm, actions: BrowserSignIn) = Fields {
    val google = form.with == SignInProvider.Google
    val hint = if (google) "ends in .apps.googleusercontent.com" else ""
    Field("Client id", form.clientId, actions::clientId, KeyboardType.Uri, hint = hint)
    if (google) Field("Client secret", form.clientSecret, actions::clientSecret, KeyboardType.Password)
}

@Composable
private fun Address(form: SignInForm, actions: BrowserSignIn) = Fields {
    Field("Mail address", form.address, actions::address, KeyboardType.Email)
    Field("Your name", form.name, actions::name)
    Words("Your browser opens. Rustle never sees your password.", color = Night.muted, lineHeight = 21.sp)
}

@Composable
private fun InBrowser(address: String) = Column(
    Modifier.fillMaxWidth().padding(start = 32.dp, end = 32.dp, top = 200.dp),
    Arrangement.spacedBy(14.dp),
    Alignment.CenterHorizontally,
) {
    Icon(Icons.mail, null, Modifier.size(40.dp), Night.accent)
    Words(
        "Finish in your browser", Modifier.semantics { heading() }, 20.sp,
        weight = FontWeight.SemiBold, align = TextAlign.Center,
    )
    Words(
        "Sign in there as $address and come back. Rustle goes on by itself.",
        color = Night.muted, lineHeight = 21.sp, align = TextAlign.Center,
    )
}

@Composable
private fun Fields(content: @Composable ColumnScope.() -> Unit) =
    Column(Modifier.padding(16.dp, 18.dp), Arrangement.spacedBy(16.dp), content = content)

@Composable
private fun Buttons(content: @Composable ColumnScope.() -> Unit) =
    Column(Modifier.padding(16.dp, 8.dp, 16.dp, 16.dp), Arrangement.spacedBy(4.dp), content = content)

@Composable
private fun Main(text: String, opens: Boolean = false, onClick: () -> Unit) = Row(
    Modifier
        .fillMaxWidth()
        .clip(BUTTON)
        .background(Night.accent)
        .clickable(role = Role.Button, onClick = onClick)
        .heightIn(min = 52.dp)
        .padding(horizontal = 12.dp, vertical = 8.dp),
    Arrangement.spacedBy(10.dp, Alignment.CenterHorizontally),
    Alignment.CenterVertically,
) {
    if (opens) Icon(Icons.open, null, Modifier.size(18.dp), Night.ground)
    Words(text, size = 15.sp, color = Night.ground, weight = FontWeight.SemiBold)
}

@Composable
private fun Second(text: String, onClick: () -> Unit) = Box(
    Modifier
        .fillMaxWidth()
        .clip(BUTTON)
        .background(Night.bar)
        .border(1.dp, Night.fieldBorder, BUTTON)
        .clickable(role = Role.Button, onClick = onClick)
        .heightIn(min = 52.dp)
        .padding(horizontal = 12.dp, vertical = 8.dp),
    contentAlignment = Alignment.Center,
) { Words(text, size = 15.sp, weight = FontWeight.SemiBold) }

@Composable
private fun Quiet(text: String, onClick: () -> Unit) = Box(
    Modifier.fillMaxWidth().clickable(role = Role.Button, onClick = onClick).heightIn(min = 48.dp),
    contentAlignment = Alignment.Center,
) { Words(text, color = Night.accent, weight = FontWeight.SemiBold) }

private val BUTTON = RoundedCornerShape(8.dp)
