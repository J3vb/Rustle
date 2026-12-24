// The menu that slides in from the left: every Inbox together, then a coloured block per account.
package com.j3vb.rustle.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.RectangleShape
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.j3vb.rustle.core.Account
import com.j3vb.rustle.core.Folder
import com.j3vb.rustle.core.FolderRole

class MenuActions(
    /** No folder means every Inbox together. */
    val goTo: (Long?) -> Unit,
    val settings: () -> Unit,
    val addAccount: () -> Unit,
)

@Composable
fun FolderMenu(accounts: List<Account>, chosen: Long?, actions: MenuActions) = Column(Modifier.fillMaxHeight()) {
    // The first account starts open and the others closed. Here are the ones a tap turned around.
    var turned by rememberSaveable { mutableStateOf(listOf<Long>()) }
    LazyColumn(Modifier.weight(1f), contentPadding = PaddingValues(horizontal = 8.dp, vertical = 12.dp)) {
        item {
            AllInboxes(accounts.sumOf { it.inboxUnread() }, chosen == null) { actions.goTo(null) }
        }
        accounts.forEachIndexed { i, account ->
            val open = (i == 0) != (account.id in turned)
            item(key = "account ${account.id}") {
                AccountHead(account, open) {
                    turned = if (account.id in turned) turned - account.id else turned + account.id
                }
            }
            if (open) {
                items(account.folders, key = { "folder ${it.id}" }) { folder ->
                    val shape = if (folder == account.folders.last()) BLOCK_END else RectangleShape
                    Box(Modifier.fillMaxWidth().clip(shape).background(account.colour.tint().copy(alpha = .08f))) {
                        FolderLine(folder, folder.id == chosen) { actions.goTo(folder.id) }
                    }
                }
            }
        }
    }
    Row(Modifier.fillMaxWidth().lineAbove(Night.border).padding(horizontal = 8.dp, vertical = 6.dp)) {
        FootButton(Icons.settings, "Settings", actions.settings)
        FootButton(Icons.add, "Add account", actions.addAccount)
    }
}

private val BLOCK = RoundedCornerShape(8.dp)
private val BLOCK_START = RoundedCornerShape(topStart = 8.dp, topEnd = 8.dp)
private val BLOCK_END = RoundedCornerShape(bottomStart = 8.dp, bottomEnd = 8.dp)
private val LINE = RoundedCornerShape(6.dp)

private fun Account.inboxUnread() = folders.filter { it.role == FolderRole.Inbox }.sumOf { it.unread }

@Composable
private fun AllInboxes(unread: Int, chosen: Boolean, onClick: () -> Unit) = Row(
    Modifier
        .fillMaxWidth()
        .clip(LINE)
        .background(if (chosen) Night.selected else Color.Transparent)
        .selectable(chosen, role = Role.Button, onClick = onClick)
        .heightIn(min = 48.dp)
        .padding(horizontal = 14.dp),
    Arrangement.spacedBy(12.dp),
    Alignment.CenterVertically,
) {
    Icon(Icons.inbox, null, Modifier.size(20.dp), Night.blue)
    Words("All inboxes", Modifier.weight(1f), 15.sp, weight = FontWeight.SemiBold, lines = 1)
    UnreadCount(unread)
}

@Composable
private fun AccountHead(account: Account, open: Boolean, onClick: () -> Unit) {
    val tint = account.colour.tint()
    Row(
        Modifier
            .padding(top = 8.dp)
            .fillMaxWidth()
            .clip(if (open) BLOCK_START else BLOCK)
            // Two layers when open, like the desktop: the block and its head.
            .background(tint.copy(alpha = .08f))
            .background(tint.copy(alpha = .18f))
            .clickable(role = Role.Button, onClick = onClick)
            .semantics {
                heading()
                stateDescription = if (open) "Open" else "Closed"
            }
            .heightIn(min = 48.dp)
            .padding(horizontal = 14.dp),
        Arrangement.spacedBy(10.dp),
        Alignment.CenterVertically,
    ) {
        Icon(Icons.mail, null, Modifier.size(18.dp), tint)
        Words(account.name, Modifier.weight(1f), 15.sp, tint, FontWeight.SemiBold, lines = 1)
        if (!open) UnreadCount(account.inboxUnread())
        Icon(if (open) Icons.down else Icons.right, null, Modifier.size(16.dp), tint)
    }
}

@Composable
private fun FolderLine(folder: Folder, chosen: Boolean, onClick: () -> Unit) = Row(
    Modifier
        .fillMaxWidth()
        .clip(LINE)
        .background(if (chosen) Night.selected else Color.Transparent)
        .selectable(chosen, enabled = folder.holdsMail, role = Role.Button, onClick = onClick)
        .heightIn(min = 48.dp)
        .padding(start = 14.dp + 16.dp * folder.depth.coerceAtMost(6), end = 14.dp),
    Arrangement.spacedBy(12.dp),
    Alignment.CenterVertically,
) {
    val (icon, tint) = folder.role.icon()
    Icon(icon, null, Modifier.size(18.dp), tint)
    Words(folder.name, Modifier.weight(1f), color = if (folder.holdsMail) Night.text else Night.muted, lines = 1)
    when (folder.role) {
        FolderRole.Drafts -> if (folder.total > 0) Mono(folder.total.toString(), Modifier.padding(horizontal = 7.dp))
        else -> UnreadCount(folder.unread)
    }
}

internal fun FolderRole.icon(): Pair<ImageVector, Color> = when (this) {
    FolderRole.Inbox -> Icons.inbox to Night.blue
    FolderRole.Drafts -> Icons.write to Night.purple
    FolderRole.Sent -> Icons.sent to Night.green
    FolderRole.Archive -> Icons.archive to Night.text
    FolderRole.Junk -> Icons.folder to Night.muted
    FolderRole.Trash -> Icons.delete to Night.muted
    FolderRole.Other -> Icons.folder to Night.amber
}

@Composable
private fun UnreadCount(count: Int) {
    if (count == 0) return
    Mono(
        count.toString(),
        Modifier
            .semantics { contentDescription = "$count unread" }
            .background(Night.accent, RoundedCornerShape(9.dp))
            .padding(horizontal = 7.dp, vertical = 2.dp),
        color = Night.ground,
    )
}

@Composable
private fun RowScope.FootButton(icon: ImageVector, label: String, onClick: () -> Unit) = Row(
    Modifier
        .weight(1f)
        .clip(LINE)
        .clickable(role = Role.Button, onClick = onClick)
        .heightIn(min = 48.dp)
        .padding(horizontal = 10.dp),
    Arrangement.spacedBy(10.dp),
    Alignment.CenterVertically,
) {
    Icon(icon, null, Modifier.size(18.dp), Night.text)
    Words(label, lines = 2)
}
