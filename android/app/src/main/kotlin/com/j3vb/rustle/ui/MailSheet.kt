// The sheet that comes up from below behind the three dots of an open mail.
package com.j3vb.rustle.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.MutableTransitionState
import androidx.compose.animation.slideInVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.j3vb.rustle.core.Folder
import com.j3vb.rustle.core.Tag
import kotlin.math.max
import kotlin.math.roundToInt

enum class SheetPage { Actions, Folders, Tags, Snooze }

/** What the sheet says about the open mail. */
class SheetMail(val clean: Boolean, val junk: Boolean, val tags: Set<Tag>, val folders: List<Folder>)

class SheetActions(
    val go: (SheetPage?) -> Unit,
    val markUnread: () -> Unit,
    val clean: (Boolean) -> Unit,
    val junk: (Boolean) -> Unit,
    val move: (Folder) -> Unit,
    val tag: (Tag, Boolean) -> Unit,
    val snooze: (SnoozeChoice) -> Unit,
)

@Composable
fun MailSheet(page: SheetPage, mail: SheetMail, now: Now, actions: SheetActions) {
    fun close() = actions.go(null)
    Sheet(page.title(), ::close) {
        when (page) {
            SheetPage.Actions -> {
                Tiles {
                    Tile(Icons.mail, Night.blue, "Mark as unread") {
                        close()
                        actions.markUnread()
                    }
                    Tile(Icons.folder, Night.amber, "Move to a folder") { actions.go(SheetPage.Folders) }
                    Tile(Icons.tag, Night.green, "Colour tag") { actions.go(SheetPage.Tags) }
                }
                Tiles {
                    Tile(Icons.clock, Night.purple, "Snooze") { actions.go(SheetPage.Snooze) }
                    Tile(Icons.text, Night.text, if (mail.clean) "Original look" else "Clean view") {
                        close()
                        actions.clean(!mail.clean)
                    }
                    Tile(Icons.junk, Night.error, if (mail.junk) "Not junk" else "Junk") {
                        close()
                        actions.junk(!mail.junk)
                    }
                }
            }
            SheetPage.Folders -> for (folder in mail.folders) {
                val (icon, tint) = folder.role.icon()
                SheetLine(folder.name, start = 16.dp * folder.depth.coerceAtMost(6), onClick = {
                    close()
                    actions.move(folder)
                }) { Icon(icon, null, Modifier.size(18.dp), tint) }
            }
            SheetPage.Tags -> for (tag in Tag.entries) {
                val on = tag in mail.tags
                Row(
                    Modifier
                        .fillMaxWidth()
                        .toggleable(on, role = Role.Checkbox) { actions.tag(tag, it) }
                        .heightIn(min = 48.dp)
                        .padding(horizontal = 4.dp),
                    Arrangement.spacedBy(14.dp),
                    Alignment.CenterVertically,
                ) {
                    Box(Modifier.size(14.dp).background(tag.tint(), CircleShape))
                    Words(tag.label(), Modifier.weight(1f), 15.sp)
                    if (on) Icon(Icons.done, null, Modifier.size(18.dp), Night.accent)
                }
            }
            SheetPage.Snooze -> for (choice in snoozeChoices(now)) {
                SheetLine(choice.label, end = { Mono(comesBack(choice.at)) }, onClick = {
                    close()
                    actions.snooze(choice)
                }) { Icon(Icons.clock, null, Modifier.size(18.dp), Night.purple) }
            }
        }
    }
}

private fun SheetPage.title() = when (this) {
    SheetPage.Actions -> null
    SheetPage.Folders -> "Move to a folder"
    SheetPage.Tags -> "Colour tag"
    SheetPage.Snooze -> "Snooze until"
}

/** [name] is what a screen reader calls it. */
@Composable
internal fun Sheet(
    title: String?,
    onClose: () -> Unit,
    name: String = title ?: "More",
    content: @Composable ColumnScope.() -> Unit,
) =
    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.BottomCenter) {
        Box(
            Modifier
                .fillMaxSize()
                .background(Color.Black.copy(alpha = .55f))
                .clickable(remember { MutableInteractionSource() }, null, role = Role.Button, onClick = onClose)
                .semantics { contentDescription = "Close menu" },
        )
        val shown = remember { MutableTransitionState(false).apply { targetState = true } }
        var pulled by remember { mutableFloatStateOf(0f) }
        val far = with(LocalDensity.current) { 96.dp.toPx() }
        AnimatedVisibility(shown, enter = slideInVertically { it }) {
            val shape = RoundedCornerShape(topStart = 16.dp, topEnd = 16.dp)
            Column(
                Modifier
                    .windowInsetsPadding(WindowInsets.safeDrawing)
                    .offset { IntOffset(0, pulled.roundToInt()) }
                    .draggable(
                        rememberDraggableState { pulled = max(0f, pulled + it) },
                        Orientation.Vertical,
                        onDragStopped = { if (pulled > far) onClose() else pulled = 0f },
                    )
                    .fillMaxWidth()
                    .clip(shape)
                    .background(Night.panel)
                    // A tap next to a button is not a tap on the mail behind the sheet.
                    .pointerInput(Unit) { detectTapGestures {} }
                    .semantics { paneTitle = name }
                    .padding(start = 16.dp, end = 16.dp, top = 10.dp, bottom = 20.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Box(Modifier.size(36.dp, 4.dp).background(Night.fieldBorder, CircleShape))
                if (title != null) {
                    Words(
                        title,
                        Modifier.fillMaxWidth().padding(4.dp, 12.dp, 4.dp, 6.dp).semantics { heading() },
                        15.sp, weight = FontWeight.SemiBold,
                    )
                }
                Column(Modifier.verticalScroll(rememberScrollState()), content = content)
            }
        }
    }

@Composable
private fun Tiles(content: @Composable RowScope.() -> Unit) =
    Row(
        Modifier.fillMaxWidth().padding(top = 10.dp).height(IntrinsicSize.Min),
        Arrangement.spacedBy(10.dp),
        content = content,
    )

private val TILE = RoundedCornerShape(10.dp)

@Composable
private fun RowScope.Tile(icon: ImageVector, tint: Color, label: String, onClick: () -> Unit) = Column(
    Modifier
        .weight(1f)
        .clip(TILE)
        .background(Night.bar)
        .border(1.dp, Night.border, TILE)
        .clickable(role = Role.Button, onClick = onClick)
        .fillMaxHeight()
        .heightIn(min = 84.dp)
        .padding(horizontal = 4.dp, vertical = 10.dp),
    Arrangement.spacedBy(8.dp, Alignment.CenterVertically),
    Alignment.CenterHorizontally,
) {
    Icon(icon, null, Modifier.size(22.dp), tint)
    Words(label, size = 13.sp, align = TextAlign.Center)
}

@Composable
internal fun SheetLine(
    text: String,
    start: Dp = 0.dp,
    end: @Composable () -> Unit = {},
    onClick: () -> Unit,
    icon: @Composable () -> Unit,
) = Row(
    Modifier
        .fillMaxWidth()
        .clickable(role = Role.Button, onClick = onClick)
        .heightIn(min = 48.dp)
        .padding(start = 4.dp + start, end = 4.dp),
    Arrangement.spacedBy(12.dp),
    Alignment.CenterVertically,
) {
    icon()
    Words(text, Modifier.weight(1f), 15.sp, lines = 1)
    end()
}
