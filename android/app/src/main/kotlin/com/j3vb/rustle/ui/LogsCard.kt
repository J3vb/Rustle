// Help: the logs to send along with a problem, and what is in them.
package com.j3vb.rustle.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

@Composable
fun LogsCard(share: () -> Unit, save: () -> Unit) = Card {
    Column(Modifier.fillMaxWidth().padding(16.dp), Arrangement.spacedBy(8.dp)) {
        Words("Logs for a problem", size = 15.sp, weight = FontWeight.SemiBold)
        Words(
            "In: what Rustle did the last 3 days, its last crash, the version and your phone model.",
            size = 13.sp,
            color = Night.muted,
        )
        Words("Never in: mail, passwords. Addresses are blanked.", size = 13.sp, color = Night.muted)
        UpdateButton("Share…", Modifier.fillMaxWidth().padding(top = 4.dp), onClick = share)
        UpdateButton("Save to phone", Modifier.fillMaxWidth(), filled = false, onClick = save)
    }
}
