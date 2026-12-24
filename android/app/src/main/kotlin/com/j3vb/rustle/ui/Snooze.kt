// When a snoozed mail comes back: the same choices as on the desktop.
package com.j3vb.rustle.ui

import java.time.DayOfWeek
import java.time.ZonedDateTime
import java.time.temporal.ChronoUnit

private const val MORNING = 8

/** "Later today" is not offered after this hour. */
private const val LAST_LATER = 20

data class SnoozeChoice(val label: String, val at: ZonedDateTime)

/** Soonest first. */
fun snoozeChoices(now: Now): List<SnoozeChoice> {
    val local = now.local(now.seconds)
    fun morning(days: Long) = local.toLocalDate().plusDays(days).atTime(MORNING, 0).atZone(now.zone)
    // Three hours on, at the full hour after that.
    val later = local.plusHours(3).truncatedTo(ChronoUnit.HOURS).plusHours(1)
    val toSaturday = (DayOfWeek.SATURDAY.value - local.dayOfWeek.value + 7) % 7
    val toMonday = DayOfWeek.MONDAY.value - local.dayOfWeek.value + 7
    return buildList {
        if (later.toLocalDate() == local.toLocalDate() && later.hour <= LAST_LATER) {
            add(SnoozeChoice("Later today", later))
        }
        add(SnoozeChoice("Tomorrow", morning(1)))
        if (toSaturday in 2..5) add(SnoozeChoice("This weekend", morning(toSaturday.toLong())))
        if (toMonday > 1) add(SnoozeChoice("Next week", morning(toMonday.toLong())))
    }
}
