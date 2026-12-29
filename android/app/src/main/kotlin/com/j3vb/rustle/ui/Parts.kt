// Small building blocks the screens share.
package com.j3vb.rustle.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

/** Text in the reading font. */
@Composable
fun Words(
    text: String,
    modifier: Modifier = Modifier,
    size: TextUnit = 14.sp,
    color: Color = Night.text,
    weight: FontWeight = FontWeight.Normal,
    lines: Int = Int.MAX_VALUE,
    lineHeight: TextUnit = TextUnit.Unspecified,
    align: TextAlign? = null,
) = Text(
    text, modifier,
    maxLines = lines,
    textAlign = align,
    overflow = TextOverflow.Ellipsis,
    style = TextStyle(color, size, weight, fontFamily = LocalFonts.current.text, lineHeight = lineHeight),
)

/** Times and counts. */
@Composable
fun Mono(text: String, modifier: Modifier = Modifier, lines: Int = 1, color: Color = Night.muted) = Text(
    text, modifier,
    maxLines = lines,
    overflow = TextOverflow.Ellipsis,
    style = TextStyle(color, 11.sp, fontFamily = LocalFonts.current.mono),
)

/** The bar at the top. Its colour goes on behind the clock of the phone. */
@Composable
fun TopBar(colour: Color = Night.panel, content: @Composable RowScope.() -> Unit) = Row(
    Modifier
        .fillMaxWidth()
        .background(colour)
        .lineBelow(Night.border)
        .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Top + WindowInsetsSides.Horizontal))
        .heightIn(min = 56.dp)
        .padding(horizontal = 4.dp),
    verticalAlignment = Alignment.CenterVertically,
    content = content,
)

@Composable
fun IconButton(icon: ImageVector, label: String, tint: Color = Night.text, onClick: () -> Unit) = Box(
    Modifier.size(48.dp).clickable(role = Role.Button, onClick = onClick),
    contentAlignment = Alignment.Center,
) {
    Icon(icon, contentDescription = label, Modifier.size(22.dp), tint)
}

/** One of a few choices. It is 32 high as drawn; the finger gets 48. */
@Composable
fun Chip(text: String, on: Boolean, role: Role = Role.Tab, onClick: () -> Unit) = Box(
    Modifier.heightIn(min = 48.dp).selectable(on, role = role, onClick = onClick),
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
        Words(text, size = 13.sp, color = if (on) Night.text else Night.muted, lines = 1)
    }
}

private val CHIP = RoundedCornerShape(6.dp)

@Composable
fun Dot(color: Color) = Box(Modifier.size(6.dp).background(color, CircleShape))

/** Stands where the mail would be when the web view gave up on it. */
@Composable
fun PageNotShown(modifier: Modifier = Modifier) = Box(modifier, contentAlignment = Alignment.Center) {
    Words("This mail could not be shown.", Modifier.padding(20.dp), color = Night.onPaper, align = TextAlign.Center)
}

fun Modifier.lineBelow(color: Color): Modifier = drawBehind {
    val y = size.height - 0.5.dp.toPx()
    drawLine(color, Offset(0f, y), Offset(size.width, y), 1.dp.toPx())
}

fun Modifier.lineAbove(color: Color): Modifier = drawBehind {
    val y = 0.5.dp.toPx()
    drawLine(color, Offset(0f, y), Offset(size.width, y), 1.dp.toPx())
}

/** Tells [then] how many pixels wide this is. */
fun Modifier.measuredWidth(then: (Float) -> Unit): Modifier = onSizeChanged { then(it.width.toFloat().coerceAtLeast(1f)) }
