// A mail in the list that slides to the side. The strip behind it turns the colour of what happens.
package com.j3vb.rustle.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import kotlin.math.roundToInt
import kotlinx.coroutines.launch

/** What one side of a swipe shows and does. */
class Swipe(val label: String, val icon: ImageVector, val colour: Color, val run: () -> Unit)

/** How much of the width a mail has to go before letting go does it. */
private const val FAR = .35f

@Composable
fun SwipeRow(right: Swipe?, left: Swipe?, content: @Composable () -> Unit) {
    if (right == null && left == null) return content()
    var at by remember { mutableFloatStateOf(0f) }
    var width by remember { mutableFloatStateOf(1f) }
    val moves = rememberCoroutineScope()
    val toRight by rememberUpdatedState(right)
    val toLeft by rememberUpdatedState(left)
    val side = if (at > 0) right else if (at < 0) left else null
    Box(
        Modifier
            .clipToBounds()
            .draggable(
                rememberDraggableState {
                    at = (at + it).coerceIn(if (toLeft == null) 0f else -width, if (toRight == null) 0f else width)
                },
                Orientation.Horizontal,
                onDragStopped = {
                    val done = if (abs(at) < width * FAR) null else if (at > 0) toRight else toLeft
                    done?.run?.invoke()
                    moves.launch { Animatable(at).animateTo(0f) { at = value } }
                },
            ),
    ) {
        if (side != null) Strip(side, at > 0, Modifier.matchParentSize())
        Box(
            Modifier
                .offset { IntOffset(at.roundToInt(), 0) }
                .measuredWidth { width = it }
                .background(Night.ground),
        ) { content() }
    }
}

@Composable
private fun Strip(side: Swipe, fromStart: Boolean, modifier: Modifier) = Row(
    modifier.background(side.colour).padding(horizontal = 22.dp).clearAndSetSemantics {},
    Arrangement.spacedBy(10.dp, if (fromStart) Alignment.Start else Alignment.End),
    Alignment.CenterVertically,
) {
    val icon = @Composable { Icon(side.icon, null, Modifier.size(22.dp), Night.ground) }
    if (fromStart) icon()
    Words(side.label, color = Night.ground, weight = FontWeight.SemiBold, lines = 1)
    if (!fromStart) icon()
}
