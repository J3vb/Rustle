// One open mail: who sent it, the mail itself on a white card, and the answer buttons.
package com.j3vb.rustle.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.sizeIn
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.j3vb.rustle.Reading
import com.j3vb.rustle.core.MailFile
import com.j3vb.rustle.core.OpenMail
import kotlin.math.roundToInt

class ReadingActions(
    val back: () -> Unit,
    val archive: () -> Unit,
    val delete: () -> Unit,
    val flag: () -> Unit,
    val more: () -> Unit,
    val showPictures: () -> Unit,
    val file: (MailFile) -> Unit,
    val reply: () -> Unit,
    val replyAll: () -> Unit,
    val forward: () -> Unit,
    /** Is there a mail [step] places down the list from this one? */
    val has: (step: Int) -> Boolean = { false },
    val go: (step: Int) -> Unit = {},
    val junk: () -> Unit = {},
    val notScam: () -> Unit = {},
)

/** [page] draws the mail's own HTML: the web view on the phone, something else in tests. */
@Composable
fun ReadingScreen(
    reading: Reading,
    now: Now,
    actions: ReadingActions,
    /** Whether the scam warning can offer Junk. */
    canJunk: Boolean = false,
    page: @Composable (OpenMail, Modifier) -> Unit,
) = Column(Modifier.fillMaxSize().background(Night.ground)) {
    val flagged = reading.row.flagged
    TopBar {
        IconButton(Icons.back, "Back", onClick = actions.back)
        Spacer(Modifier.weight(1f))
        IconButton(Icons.archive, "Archive", onClick = actions.archive)
        IconButton(Icons.delete, "Delete", onClick = actions.delete)
        IconButton(
            Icons.flag,
            if (flagged) "Remove flag" else "Flag",
            if (flagged) Night.accent else Night.text,
            actions.flag,
        )
        IconButton(Icons.more, "More", onClick = actions.more)
    }
    val moves = rememberCoroutineScope()
    val sideways = LocalSideways.current
    val latest by rememberUpdatedState(actions)
    val turn = remember(moves, sideways) { Turn(moves, sideways, { latest.has(it) }, { latest.go(it) }) }
    Box(Modifier.weight(1f).fillMaxWidth().clipToBounds().measuredWidth { turn.width = it }.then(turn.area)) {
        Column(Modifier.fillMaxSize().offset { IntOffset(turn.at.roundToInt(), 0) }) {
            MailHead(reading, now, turn, actions.file)
            val shown = reading.clean ?: reading.mail
            val scam = shown?.scam.orEmpty()
            if (scam.isNotEmpty() && !reading.trusted) {
                ScamBox(scam, actions.junk.takeIf { canJunk }, actions.notScam)
            }
            if (shown?.picturesHidden == true) PicturesHidden(actions.showPictures)
            Box(
                Modifier
                    .weight(1f)
                    .fillMaxWidth()
                    .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal))
                    .padding(horizontal = 12.dp, vertical = 14.dp),
                contentAlignment = Alignment.Center,
            ) {
                when {
                    shown != null ->
                        page(shown, Modifier.fillMaxSize().clip(RoundedCornerShape(8.dp)).background(Night.paper))
                    reading.error != null -> Words(reading.error, color = Night.muted, align = TextAlign.Center)
                    else -> Words("Getting the mail…", color = Night.muted)
                }
            }
        }
    }
    Row(
        Modifier
            .fillMaxWidth()
            .background(Night.panel)
            .lineAbove(Night.border)
            .windowInsetsPadding(
                WindowInsets.safeDrawing.only(WindowInsetsSides.Bottom + WindowInsetsSides.Horizontal),
            )
            .padding(horizontal = 12.dp, vertical = 10.dp),
        Arrangement.spacedBy(8.dp),
    ) {
        AnswerButton(Icons.reply, "Reply", actions.reply)
        AnswerButton(Icons.replyAll, "Reply all", actions.replyAll)
        AnswerButton(Icons.forward, "Forward", actions.forward)
    }
}

@Composable
private fun MailHead(reading: Reading, now: Now, turn: Turn, onFile: (MailFile) -> Unit) = Column(
    Modifier
        .fillMaxWidth()
        .lineBelow(Night.border)
        .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal))
        .padding(top = 14.dp, bottom = 12.dp),
    Arrangement.spacedBy(10.dp),
) {
    val row = reading.row
    Words(
        subjectOrNone(row.subject),
        Modifier.padding(horizontal = 16.dp).then(turn.spoken),
        18.sp, weight = FontWeight.SemiBold, lines = 4, lineHeight = 23.4.sp,
    )
    Row(Modifier.padding(horizontal = 16.dp), Arrangement.spacedBy(10.dp), Alignment.CenterVertically) {
        Box(
            Modifier.size(34.dp).background(Night.accentSoft, CircleShape).clearAndSetSemantics {},
            contentAlignment = Alignment.Center,
        ) {
            Words(initial(row.from), size = 16.sp, color = Night.accent, weight = FontWeight.SemiBold, lines = 1)
        }
        Column(Modifier.weight(1f), Arrangement.spacedBy(2.dp)) {
            Words(row.from, weight = FontWeight.SemiBold, lines = 1)
            val to = reading.mail?.let { receivers(it.to, it.cc) + " · " }.orEmpty()
            Mono(to + longDate(row.date, now))
        }
    }
    val files = reading.mail?.files.orEmpty()
    if (files.isNotEmpty()) Files(files, turn.keepsFinger, onFile)
}

/** One row, however many there are: the rest slides in from the right. */
@Composable
private fun Files(files: List<MailFile>, modifier: Modifier, onOpen: (MailFile) -> Unit) = LazyRow(
    modifier,
    contentPadding = PaddingValues(horizontal = 16.dp),
    horizontalArrangement = Arrangement.spacedBy(8.dp),
) {
    items(files) { file -> FileButton(file.name, file.mime, file.size, null, { onOpen(file) }) }
}

/** [spoken] is for a screen reader, when a tap does something else than open the file. */
@Composable
fun FileButton(
    name: String,
    mime: String,
    size: Long,
    spoken: String?,
    onClick: () -> Unit,
    end: @Composable () -> Unit = {},
) {
    val shape = RoundedCornerShape(8.dp)
    Row(
        Modifier
            .clip(shape)
            .background(Night.bar)
            .border(1.dp, Night.border, shape)
            .clickable(onClickLabel = spoken, role = Role.Button, onClick = onClick)
            .heightIn(min = 48.dp)
            .padding(start = 7.dp, end = 12.dp, top = 6.dp, bottom = 6.dp),
        Arrangement.spacedBy(8.dp),
        Alignment.CenterVertically,
    ) {
        Box(
            Modifier
                .clearAndSetSemantics {}
                .sizeIn(34.dp, 34.dp)
                .background(Night.badge, RoundedCornerShape(6.dp))
                .padding(horizontal = 3.dp),
            contentAlignment = Alignment.Center,
        ) {
            Mono(fileKind(name, mime), color = if (isPicture(mime)) Night.green else Night.blue)
        }
        // A very long name must not push the next file out of sight.
        Column(Modifier.widthIn(max = 220.dp), Arrangement.spacedBy(2.dp)) {
            Words(name, size = 13.sp, lines = 1)
            Mono(fileSize(size))
        }
        end()
    }
}

@Composable
private fun PicturesHidden(onShow: () -> Unit) = Row(
    Modifier
        .fillMaxWidth()
        .background(Night.note)
        .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal))
        .padding(horizontal = 16.dp),
    Arrangement.spacedBy(8.dp),
    Alignment.CenterVertically,
) {
    Icon(Icons.pictures, null, Modifier.size(16.dp), Night.accent)
    Words("Pictures hidden for this sender", Modifier.weight(1f), 12.5.sp)
    Box(
        Modifier.heightIn(min = 48.dp).clickable(role = Role.Button, onClick = onShow),
        contentAlignment = Alignment.Center,
    ) {
        Box(
            Modifier
                .heightIn(min = 32.dp)
                .border(1.dp, Night.accent, RoundedCornerShape(6.dp))
                .padding(horizontal = 10.dp),
            contentAlignment = Alignment.Center,
        ) {
            Words("Show", size = 12.5.sp, color = Night.accent, lines = 1)
        }
    }
}

@Composable
private fun RowScope.AnswerButton(icon: ImageVector, label: String, onClick: () -> Unit) {
    val shape = RoundedCornerShape(6.dp)
    val button = Modifier
        .weight(1f)
        .heightIn(min = 48.dp)
        .clip(shape)
        .background(Night.bar)
        .border(1.dp, Night.border, shape)
        .clickable(role = Role.Button, onClick = onClick)
        .padding(4.dp)
    val drawing = @Composable { Icon(icon, null, Modifier.size(18.dp), Night.text) }
    val word = @Composable { Words(label, size = 13.sp, lines = 1) }
    // With the big letters of the phone's settings the word needs the whole width.
    if (LocalDensity.current.fontScale > 1.3f) {
        Column(button, Arrangement.Center, Alignment.CenterHorizontally) {
            drawing()
            word()
        }
    } else {
        Row(button, Arrangement.spacedBy(6.dp, Alignment.CenterHorizontally), Alignment.CenterVertically) {
            drawing()
            word()
        }
    }
}
