// Dates and other small texts on the screens.
package com.j3vb.rustle.ui

import com.j3vb.rustle.core.MailFilter
import com.j3vb.rustle.core.Person
import com.j3vb.rustle.core.SyncStatus
import java.time.Instant
import java.time.ZoneId
import java.time.ZonedDateTime
import java.time.format.DateTimeFormatter
import java.time.temporal.ChronoUnit
import java.util.Locale

/** What time it is, and where. */
data class Now(val seconds: Long, val zone: ZoneId) {
    fun local(at: Long): ZonedDateTime = Instant.ofEpochSecond(at).atZone(zone)

    fun daysSince(at: Long): Long = ChronoUnit.DAYS.between(local(at).toLocalDate(), local(seconds).toLocalDate())

    fun sameYear(at: Long): Boolean = local(at).year == local(seconds).year
}

private fun pattern(text: String) = DateTimeFormatter.ofPattern(text, Locale.ENGLISH)

private val CLOCK = pattern("HH:mm")
private val WEEKDAY = pattern("EEE")
private val DAY = pattern("MMM d")
private val DATE = pattern("yyyy-MM-dd")
private val DAY_LONG = pattern("EEE d MMM")

/** Short, for the list, the same way as on the desktop: 20:14, Thu, Dec 3, 2025-12-03. */
fun shortDate(at: Long, now: Now): String {
    val local = now.local(at)
    return when {
        now.daysSince(at) == 0L -> local.format(CLOCK)
        now.daysSince(at) in 1..6 -> local.format(WEEKDAY)
        now.sameYear(at) -> local.format(DAY)
        else -> local.format(DATE)
    }
}

/** For the open mail: today 20:14, yesterday 20:14, Thu 3 Dec 20:14, 2025-12-03 20:14. */
fun longDate(at: Long, now: Now): String {
    val local = now.local(at)
    val day = when {
        now.daysSince(at) == 0L -> "today"
        now.daysSince(at) == 1L -> "yesterday"
        now.sameYear(at) -> local.format(DAY_LONG)
        else -> local.format(DATE)
    }
    return "$day ${local.format(CLOCK)}"
}

/** "to me", "to Lotte", "to me and 2 others". */
fun receivers(to: List<Person>, cc: List<Person>): String {
    val all = to + cc
    val first = all.find { it.isMe } ?: all.firstOrNull() ?: return "to nobody"
    val name = if (first.isMe) "me" else first.name ?: first.address
    return when (val others = all.size - 1) {
        0 -> "to $name"
        1 -> "to $name and 1 other"
        else -> "to $name and $others others"
    }
}

fun syncLine(sync: SyncStatus, now: Now): String {
    val last = sync.lastCheck?.let { now.local(it).format(CLOCK) }
    val next = sync.nextCheck?.let { now.local(it).format(CLOCK) }
    return when {
        sync.running -> "Checking for mail…"
        sync.error != null -> sync.error
        last == null -> "Not checked yet"
        next == null -> "Synced $last"
        else -> "Synced $last · next check $next"
    }
}

fun MailFilter.label(): String = when (this) {
    MailFilter.All -> "All"
    MailFilter.Unread -> "Unread"
    MailFilter.Flagged -> "Flagged"
    MailFilter.HasFiles -> "Has files"
}

fun MailFilter.nothing(): String = when (this) {
    MailFilter.All -> "No mail"
    MailFilter.Unread -> "No unread mail"
    MailFilter.Flagged -> "No flagged mail"
    MailFilter.HasFiles -> "No mail with files"
}

fun subjectOrNone(subject: String): String = subject.ifBlank { "(no subject)" }

fun initial(name: String): String =
    name.firstOrNull { it.isLetterOrDigit() }?.uppercase() ?: "?"
