// The Inbox: the filter chips, the list of mail, the line that says when mail was last checked.
package com.j3vb.rustle.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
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
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.j3vb.rustle.Shown
import com.j3vb.rustle.core.MailFilter
import com.j3vb.rustle.core.MailRow
import com.j3vb.rustle.core.SyncStatus

class InboxActions(
    val folders: () -> Unit,
    val search: () -> Unit,
    val write: () -> Unit,
    val filter: (MailFilter) -> Unit,
    val open: (MailRow) -> Unit,
    val more: () -> Unit,
)

@Composable
fun InboxScreen(
    shown: Shown?,
    filter: MailFilter,
    sync: SyncStatus,
    now: Now,
    scroll: LazyListState,
    actions: InboxActions,
) = Column(Modifier.fillMaxSize().background(Night.ground)) {
    TopBar {
        IconButton(Icons.menu, "Folders", onClick = actions.folders)
        Column(Modifier.weight(1f).padding(start = 4.dp), Arrangement.spacedBy(1.dp)) {
            Words("Inbox", size = 17.sp, weight = FontWeight.SemiBold, lines = 1)
            Mono("All inboxes" + shown?.let { " · ${it.list.unread} unread" }.orEmpty())
        }
        IconButton(Icons.search, "Search", onClick = actions.search)
    }
    Filters(filter, actions.filter)
    Box(Modifier.weight(1f).fillMaxWidth()) {
        if (shown != null) MailRows(shown, now, scroll, actions)
        WriteButton(Modifier.align(Alignment.BottomEnd), actions.write)
    }
    SyncStrip(sync, now)
}

@Composable
private fun Filters(chosen: MailFilter, onChoose: (MailFilter) -> Unit) = Row(
    Modifier
        .fillMaxWidth()
        .lineBelow(Night.border)
        .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal))
        .horizontalScroll(rememberScrollState())
        .padding(horizontal = 12.dp, vertical = 2.dp)
        .selectableGroup(),
    Arrangement.spacedBy(8.dp),
) {
    for (filter in MailFilter.entries) {
        val on = filter == chosen
        // The chip is 32 high as drawn; the finger gets 48.
        Box(
            Modifier
                .heightIn(min = 48.dp)
                .selectable(on, role = Role.Tab, onClick = { onChoose(filter) }),
            contentAlignment = Alignment.Center,
        ) {
            Box(
                Modifier
                    .heightIn(min = 32.dp)
                    .clip(CHIP)
                    .background(if (on) Night.selected else Color.Transparent)
                    .border(1.dp, if (on) Night.accent else Night.border, CHIP)
                    .padding(horizontal = 12.dp),
                contentAlignment = Alignment.Center,
            ) {
                Words(filter.label(), size = 13.sp, color = if (on) Night.text else Night.muted, lines = 1)
            }
        }
    }
}

private val CHIP = RoundedCornerShape(6.dp)

@Composable
private fun MailRows(shown: Shown, now: Now, scroll: LazyListState, actions: InboxActions) {
    val rows = shown.list.rows
    if (rows.isEmpty()) {
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            Words(shown.asked.filter.nothing(), color = Night.muted)
        }
        return
    }
    val nearEnd by remember(scroll) {
        derivedStateOf {
            val layout = scroll.layoutInfo
            val last = layout.visibleItemsInfo.lastOrNull()?.index ?: 0
            layout.totalItemsCount > 0 && last >= layout.totalItemsCount - 20
        }
    }
    LaunchedEffect(nearEnd, shown) { if (nearEnd) actions.more() }
    LazyColumn(
        Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal)),
        state = scroll,
        // The last mail can be scrolled out from under the Write button.
        contentPadding = PaddingValues(bottom = 80.dp),
    ) {
        items(rows, key = { it.id }) { row -> MailLine(row, now, actions.open) }
    }
}

@Composable
private fun MailLine(row: MailRow, now: Now, onOpen: (MailRow) -> Unit) = Row(
    Modifier
        .fillMaxWidth()
        .heightIn(min = 58.dp)
        .lineBelow(Night.rowBorder)
        .clickable { onOpen(row) }
        .semantics { if (row.unread) stateDescription = "Unread" }
        .padding(start = 10.dp, end = 14.dp, top = 6.dp, bottom = 6.dp),
    Arrangement.spacedBy(10.dp),
    Alignment.CenterVertically,
) {
    Dot(if (row.unread) Night.accent else Color.Transparent)
    Column(Modifier.weight(1f), Arrangement.spacedBy(3.dp)) {
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Words(
                row.from,
                Modifier.weight(1f).alignByBaseline(),
                weight = if (row.unread) FontWeight.SemiBold else FontWeight.Normal,
                lines = 1,
            )
            Mono(shortDate(row.date, now), Modifier.alignByBaseline())
        }
        Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
            Words(subjectOrNone(row.subject), Modifier.weight(1f), 13.sp, Night.muted, lines = 1)
            if (row.hasFiles) Icon(Icons.files, "Has files", Modifier.size(14.dp), Night.muted)
            if (row.flagged) Icon(Icons.flag, "Flagged", Modifier.size(14.dp), Night.accent)
        }
    }
}

@Composable
private fun WriteButton(modifier: Modifier, onClick: () -> Unit) = Box(
    modifier
        .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal))
        .padding(16.dp)
        .shadow(8.dp, RoundedCornerShape(14.dp))
        .size(56.dp)
        .background(Night.accent)
        .clickable(role = Role.Button, onClick = onClick),
    contentAlignment = Alignment.Center,
) {
    Icon(Icons.write, "Write mail", Modifier.size(24.dp), Night.ground)
}

@Composable
private fun SyncStrip(sync: SyncStatus, now: Now) = Row(
    Modifier
        .fillMaxWidth()
        .background(Night.panel)
        .lineAbove(Night.border)
        .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Bottom + WindowInsetsSides.Horizontal))
        .heightIn(min = 30.dp)
        .padding(horizontal = 14.dp),
    Arrangement.spacedBy(8.dp),
    Alignment.CenterVertically,
) {
    Dot(
        when {
            sync.running -> Night.accent
            sync.error != null -> Night.error
            sync.lastCheck == null -> Night.muted
            else -> Night.ok
        },
    )
    Mono(syncLine(sync, now), Modifier.padding(vertical = 4.dp), lines = 3)
}

@Composable
private fun Dot(color: Color) = Box(Modifier.size(6.dp).background(color, CircleShape))
