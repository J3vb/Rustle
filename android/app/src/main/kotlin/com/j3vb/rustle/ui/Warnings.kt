// What warns: a mail that looks like a scam, a link that looks wrong, an account that is signed out.
package com.j3vb.rustle.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.j3vb.rustle.core.Account
import com.j3vb.rustle.core.LinkCheck

/** The red box above a mail. [junk] is null when the mail can not go there. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun ScamBox(reasons: List<String>, junk: (() -> Unit)?, notScam: () -> Unit) = RedBox {
    Words(
        "Be careful: this mail looks like a scam",
        Modifier.semantics { heading() },
        color = Night.error, weight = FontWeight.Bold,
    )
    // Many reasons must not push the mail off the screen.
    Column(Modifier.heightIn(max = 160.dp).verticalScroll(rememberScrollState()), Arrangement.spacedBy(4.dp)) {
        for (reason in reasons) Words("• $reason", size = 12.5.sp, color = Night.scamText, lineHeight = 18.sp)
    }
    FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        if (junk != null) BoxButton("Move to Junk", true, junk)
        BoxButton("Not a scam", false, notScam)
    }
}

/** On top of the list, for an account that gets no mail until it is signed in again. */
@Composable
fun SignedOutCard(account: Account, waiting: Boolean, signIn: () -> Unit) = RedBox {
    Words("${account.address} is signed out", color = Night.error, weight = FontWeight.Bold)
    Words("No new mail until you sign in again.", size = 12.5.sp, color = Night.scamText)
    BoxButton(if (waiting) "Waiting for the browser…" else "Sign in", true, signIn)
}

/** From below, before a link that looks wrong goes to the browser. */
@Composable
fun LinkSheet(check: LinkCheck, open: () -> Unit, close: () -> Unit) =
    Sheet(null, close, name = "This link may not go where it says") {
        Words(
            "This link may not go where it says",
            Modifier.padding(top = 16.dp, bottom = 10.dp).semantics { heading() },
            18.sp, Night.amber, FontWeight.SemiBold,
        )
        Column(Modifier.heightIn(max = 220.dp).verticalScroll(rememberScrollState())) {
            for (reason in check.reasons) Words(reason, color = Night.muted, lineHeight = 21.sp)
            Words("It really goes to", Modifier.padding(top = 12.dp), 12.5.sp, Night.muted)
            Words(check.site, size = 19.sp, weight = FontWeight.Bold)
        }
        Column(Modifier.padding(top = 18.dp), Arrangement.spacedBy(10.dp)) {
            Answer("Don't open", Night.accent, Color.Transparent, Night.accent, true, close)
            Answer("Open anyway", Night.text, Color.Transparent, Night.fieldBorder, true, open)
        }
    }

@Composable
private fun RedBox(content: @Composable () -> Unit) {
    val shape = RoundedCornerShape(8.dp)
    Column(
        Modifier
            .fillMaxWidth()
            .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal))
            .padding(start = 12.dp, end = 12.dp, top = 10.dp)
            .background(Night.scam, shape)
            .border(1.dp, Night.scamBorder, shape)
            .padding(start = 12.dp, end = 12.dp, top = 12.dp, bottom = 4.dp),
        Arrangement.spacedBy(6.dp),
    ) { content() }
}

/** 36 high as drawn; the finger gets 48. */
@Composable
private fun BoxButton(text: String, strong: Boolean, onClick: () -> Unit) {
    val shape = RoundedCornerShape(6.dp)
    Box(
        Modifier.heightIn(min = 48.dp).clickable(role = Role.Button, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Box(
            Modifier
                .heightIn(min = 36.dp)
                .clip(shape)
                .background(if (strong) Night.scamBorder else Color.Transparent)
                .border(1.dp, Night.scamBorder, shape)
                .padding(horizontal = 14.dp),
            contentAlignment = Alignment.Center,
        ) {
            Words(
                text,
                size = 13.sp,
                color = if (strong) Night.pick(0xFFFFFFFF, 0xFF5C1A15) else Night.scamText,
                weight = if (strong) FontWeight.SemiBold else FontWeight.Normal,
                lines = 1,
            )
        }
    }
}
