// The sheet for one file of a mail: open it, save it or send it to another app.
package com.j3vb.rustle.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.sizeIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.j3vb.rustle.core.MailFile
import com.j3vb.rustle.safeToOpen

/** What the phone can do with a file. The first number is the mail. */
class FileActions(
    val open: (Long, MailFile) -> Unit,
    val save: (Long, MailFile) -> Unit,
    val share: (Long, MailFile) -> Unit,
)

@Composable
fun FileSheet(mail: Long, file: MailFile, actions: FileActions, onClose: () -> Unit) {
    fun then(act: (Long, MailFile) -> Unit): () -> Unit = {
        onClose()
        act(mail, file)
    }
    Sheet(null, onClose, name = file.name) {
        Row(
            Modifier.fillMaxWidth().padding(top = 16.dp, bottom = 16.dp),
            Arrangement.spacedBy(12.dp),
            Alignment.CenterVertically,
        ) {
            Box(
                Modifier
                    .clearAndSetSemantics {}
                    .sizeIn(40.dp, 40.dp)
                    .background(Night.badge, SMALL)
                    .padding(horizontal = 4.dp),
                contentAlignment = Alignment.Center,
            ) {
                val tint = if (isPicture(file.mime)) Night.green else Night.blue
                Mono(fileKind(file.name, file.mime), color = tint)
            }
            Column(Modifier.weight(1f), Arrangement.spacedBy(3.dp)) {
                Words(file.name, Modifier.semantics { heading() }, 16.sp, weight = FontWeight.SemiBold, lines = 3)
                Mono(fileSize(file.size))
            }
        }
        Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
            if (safeToOpen(file.name)) {
                Act(Icons.open, "Open", "In the app of your phone for this file", then(actions.open), main = true)
                Act(Icons.save, "Save", "You choose the folder", then(actions.save))
                Act(Icons.share, "Share", "Send it to another app", then(actions.share))
            } else {
                Words(
                    "Rustle only opens kinds of files that are known to be safe. This one you can save.",
                    size = 13.sp, color = Night.muted, lineHeight = 19.sp,
                )
                Act(Icons.save, "Save", "You choose the folder", then(actions.save))
            }
        }
    }
}

@Composable
private fun Act(icon: ImageVector, title: String, about: String, onClick: () -> Unit, main: Boolean = false) = Row(
    Modifier
        .fillMaxWidth()
        .clip(CARD)
        .background(if (main) Night.accentSoft else Night.bar)
        .border(1.dp, if (main) Night.accent else Night.border, CARD)
        .clickable(role = Role.Button, onClick = onClick)
        .heightIn(min = 56.dp)
        .padding(horizontal = 14.dp, vertical = 8.dp),
    Arrangement.spacedBy(14.dp),
    Alignment.CenterVertically,
) {
    Icon(icon, null, Modifier.size(22.dp), if (main) Night.accent else Night.text)
    Column(Modifier.weight(1f), Arrangement.spacedBy(2.dp)) {
        Words(title, size = 15.sp, weight = FontWeight.SemiBold)
        Words(about, size = 13.sp, color = if (main) Night.text else Night.muted)
    }
}

private val CARD = RoundedCornerShape(8.dp)
private val SMALL = RoundedCornerShape(6.dp)
