// The bar over the list while mails are picked, and the sheet with more to do with them.
package com.j3vb.rustle.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.j3vb.rustle.core.Folder
import com.j3vb.rustle.core.MailRow

class PickActions(
    val done: () -> Unit,
    val archive: () -> Unit,
    val delete: () -> Unit,
    val read: () -> Unit,
    val more: () -> Unit,
)

@Composable
fun PickBar(rows: List<MailRow>, actions: PickActions) = TopBar(Night.accentSoft) {
    IconButton(Icons.close, "Stop picking", onClick = actions.done)
    Words(
        "${rows.size} picked",
        Modifier.weight(1f).padding(start = 4.dp).semantics { heading() },
        17.sp, weight = FontWeight.SemiBold, lines = 1,
    )
    IconButton(Icons.archive, "Archive", onClick = actions.archive)
    IconButton(Icons.delete, "Delete", onClick = actions.delete)
    IconButton(
        Icons.mail,
        if (rows.any { it.unread }) "Mark as read" else "Mark as unread",
        onClick = actions.read,
    )
    IconButton(Icons.more, "More", onClick = actions.more)
}

enum class ListPage { More, Folders, Snooze }

/** [rows] are the mails it is about. */
data class ListSheetState(val page: ListPage, val rows: List<MailRow>)

class ListSheetActions(
    val go: (ListSheetState?) -> Unit,
    val flag: (List<MailRow>) -> Unit,
    val junk: (List<MailRow>, Boolean) -> Unit,
    val move: (List<MailRow>, Folder) -> Unit,
    val snooze: (List<MailRow>, SnoozeChoice) -> Unit,
    val pickAll: () -> Unit,
)

/** [folders] is empty when the mails are not all of one account. */
@Composable
fun ListSheet(state: ListSheetState, folders: List<Folder>, junk: Boolean, now: Now, actions: ListSheetActions) {
    fun close() = actions.go(null)
    val title = when (state.page) {
        ListPage.More -> null
        ListPage.Folders -> "Move to a folder"
        ListPage.Snooze -> "Snooze until"
    }
    Sheet(title, ::close) {
        Column {
            when (state.page) {
                ListPage.More -> {
                    SheetLine("Move to a folder", onClick = { actions.go(state.copy(page = ListPage.Folders)) }) {
                        Icon(Icons.folder, null, Modifier.size(18.dp), Night.amber)
                    }
                    val flag = if (state.rows.any { !it.flagged }) "Flag" else "Remove flag"
                    SheetLine(flag, onClick = {
                        close()
                        actions.flag(state.rows)
                    }) { Icon(Icons.flag, null, Modifier.size(18.dp), Night.accent) }
                    SheetLine("Snooze", onClick = { actions.go(state.copy(page = ListPage.Snooze)) }) {
                        Icon(Icons.clock, null, Modifier.size(18.dp), Night.purple)
                    }
                    SheetLine(if (junk) "Not junk" else "Junk", onClick = {
                        close()
                        actions.junk(state.rows, !junk)
                    }) { Icon(Icons.junk, null, Modifier.size(18.dp), Night.error) }
                    SheetLine("Select all", onClick = {
                        close()
                        actions.pickAll()
                    }) { Icon(Icons.done, null, Modifier.size(18.dp), Night.text) }
                }
                ListPage.Folders -> {
                    if (folders.isEmpty()) {
                        Words("Pick mail of one account to move it.", Modifier.padding(4.dp, 12.dp), color = Night.muted)
                        Spacer(Modifier.size(8.dp))
                    }
                    for (folder in folders) {
                        val (icon, tint) = folder.role.icon()
                        SheetLine(folder.name, start = 16.dp * folder.depth.coerceAtMost(6), onClick = {
                            close()
                            actions.move(state.rows, folder)
                        }) { Icon(icon, null, Modifier.size(18.dp), tint) }
                    }
                }
                ListPage.Snooze -> for (choice in snoozeChoices(now)) {
                    SheetLine(choice.label, end = { Mono(comesBack(choice.at)) }, onClick = {
                        close()
                        actions.snooze(state.rows, choice)
                    }) { Icon(Icons.clock, null, Modifier.size(18.dp), Night.purple) }
                }
            }
        }
    }
}
