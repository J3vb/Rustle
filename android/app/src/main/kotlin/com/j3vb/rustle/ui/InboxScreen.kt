// A folder, or every Inbox together: the filter chips, the list of mail, the line that says when mail was last checked.
package com.j3vb.rustle.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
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
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.material3.pulltorefresh.PullToRefreshDefaults
import androidx.compose.material3.pulltorefresh.rememberPullToRefreshState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.selected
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
    val refresh: () -> Unit,
    val pick: (MailRow) -> Unit,
    val picking: PickActions,
)

/** What a swipe to the right and to the left does with one mail. */
class Swipes(val right: Swipe? = null, val left: Swipe? = null)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun InboxScreen(
    title: Title,
    shown: Shown?,
    filter: MailFilter,
    sync: SyncStatus,
    now: Now,
    scroll: LazyListState,
    actions: InboxActions,
    picked: List<MailRow> = emptyList(),
    pulling: Boolean = false,
    swipes: (MailRow) -> Swipes = { Swipes() },
    previewLines: Int = 1,
    /** Stands above the mail. */
    warnings: @Composable () -> Unit = {},
    /** Stands between the mail and the line about checking. */
    card: @Composable () -> Unit = {},
) = Column(Modifier.fillMaxSize().background(Night.ground)) {
    if (picked.isEmpty()) {
        TopBar {
            IconButton(Icons.menu, "Folders", onClick = actions.folders)
            Column(Modifier.weight(1f).padding(start = 4.dp), Arrangement.spacedBy(1.dp)) {
                Words(title.name, size = 17.sp, weight = FontWeight.SemiBold, lines = 1)
                Mono(title.below)
            }
            IconButton(Icons.search, "Search", onClick = actions.search)
        }
        Filters(filter, actions.filter)
        warnings()
    } else {
        PickBar(picked, actions.picking)
    }
    val pull = rememberPullToRefreshState()
    PullToRefreshBox(
        isRefreshing = pulling,
        onRefresh = actions.refresh,
        modifier = Modifier.weight(1f).fillMaxWidth(),
        state = pull,
        indicator = {
            PullToRefreshDefaults.Indicator(
                state = pull,
                isRefreshing = pulling,
                modifier = Modifier.align(Alignment.TopCenter),
                containerColor = Night.badge,
                color = Night.accent,
            )
        },
    ) {
        if (shown != null) {
            val ticked = picked.map { it.id }.toSet()
            MailRows(
                shown.list.rows, shown.asked.filter.nothing(), now, scroll, actions.open, actions.more,
                ticked, actions.pick, swipes, previewLines,
            )
        }
        if (picked.isEmpty()) WriteButton(Modifier.align(Alignment.BottomEnd), actions.write)
    }
    card()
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
    for (filter in MailFilter.entries) Chip(filter.label(), filter == chosen) { onChoose(filter) }
}

/**
 * [onEnd] is called when the last mail comes near: there can be more. With [onPick], holding a mail picks it,
 * and once one is [picked], tapping picks too.
 */
@Composable
fun MailRows(
    rows: List<MailRow>,
    nothing: String,
    now: Now,
    scroll: LazyListState,
    onOpen: (MailRow) -> Unit,
    onEnd: () -> Unit,
    picked: Set<Long> = emptySet(),
    onPick: ((MailRow) -> Unit)? = null,
    swipes: (MailRow) -> Swipes = { Swipes() },
    previewLines: Int = 1,
) {
    if (rows.isEmpty()) {
        // A list of one, so that it can still be pulled down.
        LazyColumn(Modifier.fillMaxSize()) {
            item {
                Box(Modifier.fillParentMaxSize(), contentAlignment = Alignment.Center) {
                    Words(nothing, color = Night.muted)
                }
            }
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
    LaunchedEffect(nearEnd, rows) { if (nearEnd) onEnd() }
    LazyColumn(
        Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal)),
        state = scroll,
        // The last mail can be scrolled out from under the Write button.
        contentPadding = PaddingValues(bottom = 80.dp),
    ) {
        items(rows, key = { it.id }) { row ->
            val picking = picked.isNotEmpty()
            val swipe = if (picking) Swipes() else swipes(row)
            SwipeRow(swipe.right, swipe.left) {
                MailLine(
                    row, now,
                    ticked = if (picking) row.id in picked else null,
                    onClick = { if (picking && onPick != null) onPick(row) else onOpen(row) },
                    onHold = onPick?.let { pick -> { pick(row) } },
                    swipe = swipe,
                    previewLines = previewLines,
                )
            }
        }
    }
}

@Composable
private fun MailLine(
    row: MailRow,
    now: Now,
    /** Null while nothing is being picked. */
    ticked: Boolean?,
    onClick: () -> Unit,
    onHold: (() -> Unit)?,
    swipe: Swipes,
    previewLines: Int,
) = Row(
    Modifier
        .fillMaxWidth()
        .heightIn(min = 58.dp)
        .background(if (ticked == true) Night.selected else Color.Transparent)
        .lineBelow(Night.rowBorder)
        .combinedClickable(onLongClickLabel = "Pick", onLongClick = onHold, onClick = onClick)
        .semantics {
            if (row.unread) stateDescription = "Unread"
            if (ticked != null) selected = ticked
            customActions = listOfNotNull(swipe.right, swipe.left).map { side ->
                CustomAccessibilityAction(side.label) {
                    side.run()
                    true
                }
            }
        }
        .padding(start = 10.dp, end = 14.dp, top = 6.dp, bottom = 6.dp),
    Arrangement.spacedBy(10.dp),
    Alignment.CenterVertically,
) {
    if (ticked == null) {
        Dot(if (row.unread) Night.accent else Color.Transparent)
    } else {
        Box(
            Modifier.size(30.dp).background(if (ticked) Night.accent else Night.accentSoft, CircleShape),
            contentAlignment = Alignment.Center,
        ) {
            if (ticked) {
                Icon(Icons.done, null, Modifier.size(18.dp), Night.ground)
            } else {
                Words(initial(row.from), color = Night.accent, weight = FontWeight.SemiBold, lines = 1)
            }
        }
    }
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
            val colour = if (previewLines > 0) Night.text else Night.muted
            Words(subjectOrNone(row.subject), Modifier.weight(1f), 13.sp, colour, lines = 1)
            for (tag in row.tags.sorted()) {
                val name = Modifier.semantics { contentDescription = tag.label() }
                Box(name.size(8.dp).background(tag.tint(), CircleShape))
            }
            if (row.hasFiles) Icon(Icons.files, "Has files", Modifier.size(14.dp), Night.muted)
            if (row.flagged) Icon(Icons.flag, "Flagged", Modifier.size(14.dp), Night.accent)
        }
        if (previewLines > 0 && row.preview.isNotEmpty()) {
            Words(row.preview, size = 13.sp, color = Night.muted, lines = previewLines)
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
