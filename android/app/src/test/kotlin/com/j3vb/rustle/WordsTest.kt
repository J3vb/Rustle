package com.j3vb.rustle

import com.j3vb.rustle.core.Person
import com.j3vb.rustle.core.SyncStatus
import com.j3vb.rustle.ui.Now
import com.j3vb.rustle.ui.initial
import com.j3vb.rustle.ui.longDate
import com.j3vb.rustle.ui.receivers
import com.j3vb.rustle.ui.shortDate
import com.j3vb.rustle.ui.syncLine
import java.time.ZoneId
import java.time.ZonedDateTime
import org.junit.Assert.assertEquals
import org.junit.Test

class WordsTest {
    private val zone = ZoneId.of("Europe/Brussels")
    private val now = Now(at(2026, 12, 18, 21, 42), zone)

    private fun at(year: Int, month: Int, day: Int, hour: Int, minute: Int) =
        ZonedDateTime.of(year, month, day, hour, minute, 0, 0, zone).toEpochSecond()

    @Test
    fun datesInTheListGetShorterTheNewerTheMailIs() {
        assertEquals("20:14", shortDate(at(2026, 12, 18, 20, 14), now))
        assertEquals("Thu", shortDate(at(2026, 12, 17, 23, 59), now))
        assertEquals("Sat", shortDate(at(2026, 12, 12, 0, 1), now))
        assertEquals("Dec 11", shortDate(at(2026, 12, 11, 23, 59), now))
        assertEquals("2025-12-18", shortDate(at(2025, 12, 18, 12, 0), now))
        // A sender with a wrong clock.
        assertEquals("Dec 19", shortDate(at(2026, 12, 19, 8, 0), now))
    }

    @Test
    fun theOpenMailSaysTheDayAndTheTime() {
        assertEquals("today 20:14", longDate(at(2026, 12, 18, 20, 14), now))
        assertEquals("yesterday 08:05", longDate(at(2026, 12, 17, 8, 5), now))
        assertEquals("Thu 3 Dec 20:14", longDate(at(2026, 12, 3, 20, 14), now))
        assertEquals("2025-12-03 20:14", longDate(at(2025, 12, 3, 20, 14), now))
    }

    @Test
    fun receiversPutMeFirst() {
        val me = Person("Alex", "alex@example.com", isMe = true)
        val lotte = Person("Lotte", "lotte@example.com")
        val shop = Person(null, "shop@example.com")
        assertEquals("to me", receivers(listOf(me), emptyList()))
        assertEquals("to me and 1 other", receivers(listOf(lotte, me), emptyList()))
        assertEquals("to Lotte and 2 others", receivers(listOf(lotte), listOf(shop, shop)))
        assertEquals("to shop@example.com", receivers(listOf(shop), emptyList()))
        assertEquals("to nobody", receivers(emptyList(), emptyList()))
    }

    @Test
    fun theStripSaysHowTheLastCheckWent() {
        val last = at(2026, 12, 18, 21, 41)
        assertEquals("Not checked yet", syncLine(SyncStatus(), now))
        assertEquals("Synced 21:41", syncLine(SyncStatus(lastCheck = last), now))
        assertEquals(
            "Synced 21:41 · next check 21:56",
            syncLine(SyncStatus(lastCheck = last, nextCheck = last + 900), now),
        )
        assertEquals("Checking for mail…", syncLine(SyncStatus(running = true, error = "old"), now))
        assertEquals("No connection", syncLine(SyncStatus(lastCheck = last, error = "No connection"), now))
    }

    @Test
    fun theCircleHasALetterForEveryName() {
        assertEquals("K", initial("Kade & Co"))
        assertEquals("É", initial("élodie"))
        assertEquals("L", initial("\"Lotte\""))
        assertEquals("?", initial("…"))
    }
}
