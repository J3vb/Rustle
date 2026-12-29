// Swiping an open mail to the side for the one next to it.
package com.j3vb.rustle.ui

import android.view.View
import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import kotlin.math.abs
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

/** The web view of the open mail. A zoomed-in mail must first scroll to its edge. */
class Sideways {
    var view: View? = null
}

val LocalSideways = staticCompositionLocalOf { Sideways() }

private const val FAR = .3f

/** A step of 1 is the next mail down the list, -1 the one above. [at] is how far the mail is pushed aside. */
class Turn(
    private val moves: CoroutineScope,
    private val sideways: Sideways,
    private val has: (step: Int) -> Boolean,
    private val go: (step: Int) -> Unit,
) {
    var at by mutableFloatStateOf(0f)
        private set
    var width = 1f

    /** The finger is on something that slides sideways by itself. */
    private var blocked = false

    /** Goes around everything that can be swiped. It must not move itself. */
    val area: Modifier = Modifier.pointerInput(this) {
        awaitEachGesture {
            val down = awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
            blocked = false
            var total = Offset.Zero
            var taken = false
            while (true) {
                val event = awaitPointerEvent(PointerEventPass.Initial)
                // Two fingers are for zooming.
                if (event.changes.size > 1) {
                    taken = false
                    break
                }
                val finger = event.changes.firstOrNull { it.id == down.id } ?: break
                if (!finger.pressed) break
                total += finger.positionChange()
                if (!taken) {
                    if (total.getDistance() <= viewConfiguration.touchSlop) continue
                    val step = if (total.x < 0) 1 else -1
                    val scrolls = sideways.view?.canScrollHorizontally(step) == true
                    if (blocked || scrolls || abs(total.x) < 2 * abs(total.y) || !has(step)) break
                    taken = true
                }
                finger.consume()
                at = total.x
            }
            release(taken)
        }
    }

    /** For what slides by itself, so that it keeps the finger. */
    val keepsFinger: Modifier = Modifier.pointerInput(this) {
        awaitEachGesture {
            awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
            blocked = true
        }
    }

    /** The same for someone who cannot swipe. */
    val spoken: Modifier = Modifier.semantics {
        customActions = listOf(1 to "Next mail", -1 to "Previous mail")
            .filter { has(it.first) }
            .map { (step, name) ->
                CustomAccessibilityAction(name) {
                    go(step)
                    true
                }
            }
    }

    private fun release(taken: Boolean) {
        val from = at
        if (from == 0f) return
        val step = if (from < 0) 1 else -1
        moves.launch {
            if (taken && abs(from) > width * FAR) {
                Animatable(from).animateTo(-step * width) { at = value }
                go(step)
                Animatable(step * width).animateTo(0f) { at = value }
            } else {
                Animatable(from).animateTo(0f) { at = value }
            }
        }
    }
}
