package com.j3vb.rustle

import com.j3vb.rustle.ui.Now
import com.j3vb.rustle.ui.comesBack
import com.j3vb.rustle.ui.snoozeChoices
import java.time.ZoneId
import java.time.ZonedDateTime
import org.junit.Assert.assertEquals
import org.junit.Test

/** The same days as in the test of the desktop (crates/app/src/snooze.rs). */
class SnoozeTest {
    private val zone = ZoneId.of("Europe/Brussels")

    private fun choices(day: Int, hour: Int, minute: Int) =
        snoozeChoices(Now(ZonedDateTime.of(2026, 12, day, hour, minute, 0, 0, zone).toEpochSecond(), zone))
            .map { it.label to comesBack(it.at) }

    @Test
    fun aTuesdayMorningOffersAllFour() = assertEquals(
        listOf(
            "Later today" to "Tue 15 Dec 13:00",
            "Tomorrow" to "Wed 16 Dec 08:00",
            "This weekend" to "Sat 19 Dec 08:00",
            "Next week" to "Mon 21 Dec 08:00",
        ),
        choices(15, 9, 20),
    )

    @Test
    fun lateFridayAndSunday() {
        assertEquals(listOf("Tomorrow" to "Sat 19 Dec 08:00", "Next week" to "Mon 21 Dec 08:00"), choices(18, 19, 0))
        assertEquals(listOf("Later today" to "Sun 20 Dec 14:00", "Tomorrow" to "Mon 21 Dec 08:00"), choices(20, 10, 0))
        assertEquals("Tomorrow", choices(15, 23, 30).first().first)
    }

    @Test
    fun aMondayGoesToTheNextOne() =
        assertEquals("Next week" to "Mon 21 Dec 08:00", choices(14, 9, 0).last())
}
