// What stands on the screen while Rustle is locked: no mail, and a button to open it.
package com.j3vb.rustle.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

@Composable
fun LockScreen(problem: String?, onUnlock: () -> Unit) =
    Column(Modifier.fillMaxSize().background(Night.ground).safeDrawingPadding()) {
        Column(
            Modifier
                .weight(1f)
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(24.dp, 130.dp, 24.dp, 24.dp),
            Arrangement.spacedBy(14.dp),
            Alignment.CenterHorizontally,
        ) {
            val tile = RoundedCornerShape(18.dp)
            Box(
                Modifier.size(72.dp).background(Night.bar, tile).border(1.dp, Night.border, tile),
                contentAlignment = Alignment.Center,
            ) { Icon(Icons.lock, null, Modifier.size(34.dp), Night.accent) }
            val title = Modifier.semantics { heading() }
            Words("Rustle is locked", title, 20.sp, weight = FontWeight.SemiBold, align = TextAlign.Center)
            Words("Your mail is hidden until you unlock it.", color = Night.muted, align = TextAlign.Center)
            if (problem != null) {
                val spoken = Modifier.semantics { liveRegion = LiveRegionMode.Polite }
                Words(problem, spoken, color = Night.error, align = TextAlign.Center)
            }
        }
        Row(
            Modifier
                .padding(16.dp, 8.dp, 16.dp, 16.dp)
                .fillMaxWidth()
                .clip(RoundedCornerShape(8.dp))
                .background(Night.accent)
                .clickable(role = Role.Button, onClick = onUnlock)
                .heightIn(min = 52.dp),
            Arrangement.spacedBy(10.dp, Alignment.CenterHorizontally),
            Alignment.CenterVertically,
        ) {
            Icon(Icons.finger, null, Modifier.size(22.dp), Night.ground)
            Words("Unlock", size = 15.sp, color = Night.ground, weight = FontWeight.SemiBold)
        }
    }
