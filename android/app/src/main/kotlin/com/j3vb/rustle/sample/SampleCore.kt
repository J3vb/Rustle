// Made-up mail, so the screens work before the mail engine is connected, and in every test.
package com.j3vb.rustle.sample

import com.j3vb.rustle.core.CoreException
import com.j3vb.rustle.core.MailCore
import com.j3vb.rustle.core.MailFile
import com.j3vb.rustle.core.MailFilter
import com.j3vb.rustle.core.MailList
import com.j3vb.rustle.core.MailRow
import com.j3vb.rustle.core.OpenMail
import com.j3vb.rustle.core.Person
import com.j3vb.rustle.core.Picture
import com.j3vb.rustle.core.SyncStatus
import java.util.Base64
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.update

/** [now] is the time all mail is counted back from, in Unix seconds. */
class SampleCore(now: Long) : MailCore {
    private val mails = MutableStateFlow(SAMPLES.mapIndexed { i, sample -> sample.at(i + 1L, now) })
    private val allowed = MutableStateFlow(emptySet<Long>())

    override val sync = MutableStateFlow(SyncStatus(lastCheck = now - 60, nextCheck = now + 14 * 60))

    override fun mails(folder: Long?, filter: MailFilter, limit: Int): Flow<MailList> =
        mails.map { all ->
            val rows = all.map { it.row }
            val found = rows.filter {
                when (filter) {
                    MailFilter.All -> true
                    MailFilter.Unread -> it.unread
                    MailFilter.Flagged -> it.flagged
                    MailFilter.HasFiles -> it.hasFiles
                }
            }
            MailList(found.take(limit), unread = rows.count { it.unread }, hasMore = found.size > limit)
        }

    override suspend fun open(mail: Long): OpenMail {
        val found = mails.value.find { it.row.id == mail } ?: throw CoreException("This mail is not here any more.")
        return found.copy(picturesHidden = found.picturesHidden && mail !in allowed.value)
    }

    override suspend fun picture(mail: Long, request: String): Picture? =
        if (mail in allowed.value && request == PARCEL_PICTURE) Picture("image/png", PARCEL_PNG) else null

    override suspend fun allowPictures(mail: Long) = allowed.update { it + mail }

    override suspend fun setRead(mails: List<Long>, read: Boolean) = change(mails) { it.copy(unread = !read) }

    override suspend fun setFlagged(mails: List<Long>, flagged: Boolean) = change(mails) { it.copy(flagged = flagged) }

    override suspend fun archive(mails: List<Long>) = remove(mails)

    override suspend fun delete(mails: List<Long>) = remove(mails)

    private fun change(ids: List<Long>, new: (MailRow) -> MailRow) =
        mails.update { all -> all.map { if (it.row.id in ids) it.copy(row = new(it.row)) else it } }

    private fun remove(ids: List<Long>) = mails.update { all -> all.filterNot { it.row.id in ids } }
}

private const val PARCEL_PICTURE = "/pic?src=https%3A%2F%2Fkade.example%2Fparcel.png"
private const val DAY = 24 * 60L

private class Sample(
    val from: String,
    val address: String,
    val subject: String,
    val minutesAgo: Long,
    val unread: Boolean = false,
    val flagged: Boolean = false,
    val files: List<MailFile> = emptyList(),
    val picturesHidden: Boolean = false,
    val body: String,
) {
    fun at(id: Long, now: Long) = OpenMail(
        row = MailRow(id, from, subject, now - minutesAgo * 60, unread, flagged, files.isNotEmpty()),
        fromAddress = address,
        to = listOf(Person("Alex", "alex@example.com", isMe = true)),
        cc = emptyList(),
        html = page(body),
        picturesHidden = picturesHidden,
        files = files,
    )
}

private fun page(body: String) =
    "<!DOCTYPE html><html><head><meta charset=\"utf-8\">" +
        "<meta name=\"viewport\" content=\"width=device-width\"><style>html{background:#fff;color:#222}" +
        "body{margin:20px;font-family:Arial,Helvetica,sans-serif;font-size:14px;line-height:1.5}</style>" +
        "</head><body>$body</body></html>"

private val SAMPLES = listOf(
    Sample(
        "Kade & Co", "orders@kade.example", "Your parcel is on its way", 88, unread = true, picturesHidden = true,
        body = "<p style=\"font-size:20px;font-weight:700;letter-spacing:1px;margin:0 0 14px\">KADE &amp; CO</p>" +
            "<img src=\"$PARCEL_PICTURE\" alt=\"\" style=\"display:block;width:100%;height:120px\">" +
            "<p style=\"font-size:18px;font-weight:700;margin:14px 0\">Your parcel is on its way</p>" +
            "<p>Good news: order 40213 left our warehouse today. Expected Saturday between 10:00 and 14:00.</p>" +
            "<p><a href=\"https://kade.example/track\" style=\"display:inline-block;background:#1F5F8B;color:#fff;" +
            "text-decoration:none;font-weight:700;padding:12px 18px;border-radius:4px\">Track parcel</a></p>",
    ),
    Sample(
        "Lotte Janssens", "lotte@example.com", "Saturday plans", 160, unread = true,
        body = "<p>Are we still on for the market? I can bring the big bags.</p><p>Lotte</p>",
    ),
    Sample(
        "City library", "loans@library.example", "Your loan ends in 3 days", 237,
        body = "<p>The book <i>The quiet garden</i> is due back in 3 days.</p>",
    ),
    Sample(
        "Thomas Peeters", "thomas@example.com", "Re: printer files", 312, flagged = true,
        files = listOf(MailFile(0, "bracket.stl", "model/stl", 184_320), MailFile(1, "hook.stl", "model/stl", 96_256)),
        body = "<p>Here are the STL files, the second one needs supports.</p><p>Thomas</p>",
    ),
    Sample(
        "Energy supplier", "billing@energy.example", "Your December bill", 450,
        files = listOf(MailFile(0, "bill-december.pdf", "application/pdf", 212_992)),
        body = "<p>Your bill is ready. Payment is collected on 2 January.</p>",
    ),
    Sample(
        "Build server", "builds@example.com", "Nightly build passed", 759,
        body = "<p>All tests passed. Nothing needs your attention.</p>",
    ),
    Sample(
        "Sofie Maes", "sofie@example.com", "Photos from the weekend", DAY,
        files = listOf(MailFile(0, "lake.jpg", "image/jpeg", 2_411_724)),
        body = "<p>Here they are, the one at the lake came out best.</p>",
    ),
    Sample(
        "Hiking club", "news@hiking.example", "New routes for January", 2 * DAY,
        body = "<p>Three new walks along the river, sign up by Friday.</p>",
    ),
    Sample(
        "Marc Willems", "marc@example.com", "Quick question", 3 * DAY,
        body = "<p>Do you still have the cable I lent you in October?</p>",
    ),
)

/** A plain orange square, stretched by the page. */
private val PARCEL_PNG: ByteArray = Base64.getDecoder().decode("iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEElEQVR4nGN4MdEfiBggFAA0UgchWJewIwAAAABJRU5ErkJggg==")
