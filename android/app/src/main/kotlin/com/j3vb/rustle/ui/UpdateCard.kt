// A newer Rustle: the card under the list of mail, and the top of Settings > Help.
package com.j3vb.rustle.ui

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.colorResource
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.j3vb.rustle.R
import com.j3vb.rustle.Update

class UpdateActions(val download: () -> Unit, val install: () -> Unit, val later: () -> Unit)

/** Nothing when [state] offers no version. */
@Composable
fun UpdateCard(state: Update, version: String, actions: UpdateActions) {
    val title: String
    val below: String
    val button: String?
    val onClick: () -> Unit
    when (state) {
        is Update.Found -> {
            title = "Rustle ${state.version} is available"
            below = state.problem ?: "You have $version."
            button = "Download"
            onClick = actions.download
        }
        is Update.Fetching -> {
            title = "Downloading Rustle ${state.version}…"
            below = "You can go on with your mail."
            button = null
            onClick = {}
        }
        is Update.Ready -> {
            title = "Rustle ${state.version} is ready"
            below = "Android asks you to confirm."
            button = "Install"
            onClick = actions.install
        }
        else -> return
    }
    Column(
        Modifier
            .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal))
            .padding(10.dp)
            .fillMaxWidth()
            .clip(BOX)
            .background(Night.bar)
            .border(1.dp, Night.fieldBorder, BOX)
            .padding(14.dp)
            .semantics { liveRegion = LiveRegionMode.Polite },
        Arrangement.spacedBy(4.dp),
    ) {
        Words(title, size = 15.sp, weight = FontWeight.SemiBold)
        Words(below, size = 13.sp, color = if (state is Update.Found && state.problem != null) Night.error else Night.muted)
        Row(
            Modifier.fillMaxWidth().padding(top = 4.dp),
            Arrangement.spacedBy(10.dp, Alignment.End),
        ) {
            UpdateButton("Later", filled = false, onClick = actions.later)
            if (button != null) UpdateButton(button, onClick = onClick)
        }
    }
}

/** The logo, the version and the one button that fits. */
@Composable
fun AboutCard(version: String, state: Update, check: () -> Unit, actions: UpdateActions) = Card {
    Column(
        Modifier.fillMaxWidth().padding(20.dp),
        Arrangement.spacedBy(6.dp),
        Alignment.CenterHorizontally,
    ) {
        Box(Modifier.size(64.dp).clip(LOGO).background(colorResource(R.color.ic_launcher_background))) {
            Image(painterResource(R.mipmap.ic_launcher_foreground), null, Modifier.size(64.dp))
        }
        Words("Rustle", size = 20.sp, weight = FontWeight.SemiBold)
        val line = when (state) {
            Update.UpToDate -> "Up to date"
            is Update.Found -> state.problem ?: "${state.version} is available"
            is Update.Ready -> "${state.version} is ready"
            is Update.CheckFailed -> "Could not check: ${state.why}"
            else -> null
        }
        Words(
            listOfNotNull("Version $version", line).joinToString(" · "),
            Modifier.semantics { liveRegion = LiveRegionMode.Polite },
            13.sp,
            Night.muted,
            align = TextAlign.Center,
        )
        val (text, onClick) = when (state) {
            Update.Checking -> "Checking…" to null
            is Update.Fetching -> "Downloading…" to null
            is Update.Found -> "Download ${state.version}" to actions.download
            is Update.Ready -> "Install ${state.version}" to actions.install
            else -> "Check for updates" to check
        }
        UpdateButton(text, Modifier.fillMaxWidth().padding(top = 8.dp), onClick = onClick)
    }
}

/** Without [onClick] it waits. The finger gets 48 high. */
@Composable
internal fun UpdateButton(text: String, modifier: Modifier = Modifier, filled: Boolean = true, onClick: (() -> Unit)?) =
    Box(
        modifier
            .clip(BUTTON)
            .background(if (!filled) Color.Transparent else if (onClick != null) Night.accent else Night.fieldBorder)
            .border(1.dp, if (filled) Color.Transparent else Night.fieldBorder, BUTTON)
            .clickable(enabled = onClick != null, role = Role.Button) { onClick?.invoke() }
            .heightIn(min = 48.dp)
            .padding(horizontal = 18.dp),
        contentAlignment = Alignment.Center,
    ) {
        val colour = if (filled && onClick != null) Night.ground else Night.text
        Words(text, color = colour, weight = FontWeight.SemiBold, lines = 1)
    }

private val BOX = RoundedCornerShape(14.dp)
private val BUTTON = RoundedCornerShape(8.dp)
private val LOGO = RoundedCornerShape(16.dp)
