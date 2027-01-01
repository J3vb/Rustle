// Made-up mail, so the screens work before the mail engine is connected, and in every test.
package com.j3vb.rustle.sample

import com.j3vb.rustle.core.Account
import com.j3vb.rustle.core.AccountColour
import com.j3vb.rustle.core.ComputerLink
import com.j3vb.rustle.core.Answer
import com.j3vb.rustle.core.CoreException
import com.j3vb.rustle.core.Draft
import com.j3vb.rustle.core.DraftFile
import com.j3vb.rustle.core.Folder
import com.j3vb.rustle.core.FolderRole
import com.j3vb.rustle.core.LinkCheck
import com.j3vb.rustle.core.MailCore
import com.j3vb.rustle.core.MailFile
import com.j3vb.rustle.core.MailFilter
import com.j3vb.rustle.core.MailList
import com.j3vb.rustle.core.MailRow
import com.j3vb.rustle.core.Moved
import com.j3vb.rustle.core.NewAccount
import com.j3vb.rustle.core.OpenMail
import com.j3vb.rustle.core.Person
import com.j3vb.rustle.core.Picture
import com.j3vb.rustle.core.Quote
import com.j3vb.rustle.core.Security
import com.j3vb.rustle.core.Server
import com.j3vb.rustle.core.Servers
import com.j3vb.rustle.core.SignInProvider
import com.j3vb.rustle.core.SyncStatus
import com.j3vb.rustle.core.Tag
import com.j3vb.rustle.core.Where
import java.io.File
import java.io.IOException
import java.util.Base64
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.update

/** [now] is the time all mail is counted back from, in Unix seconds. */
class SampleCore(private val now: Long) : MailCore {
    private val mails = MutableStateFlow(SAMPLES.mapIndexed { i, sample -> sample.at(i + 1L, now) })
    private val snoozed = MutableStateFlow(emptySet<Long>())
    private val known = MutableStateFlow(
        listOf(
            account(HOME, "Home", "alex@example.com", AccountColour.Pink, listOf("Receipts", "Travel")),
            account(WORK, "Work", "alex@work.example", AccountColour.Teal),
            account(CLUB, "Club", "board@club.example", AccountColour.Amber).copy(password = false, servers = null),
        ),
    )
    private val allowed = MutableStateFlow(emptySet<Long>())

    override val sync = MutableStateFlow(SyncStatus(lastCheck = now - 60, nextCheck = now + 14 * 60))

    override val accounts: Flow<List<Account>> = combine(known, mails, snoozed) { accounts, mails, snoozed ->
        accounts.map { account ->
            account.copy(
                folders = account.folders.map { folder ->
                    val inside = mails.filter { it.row.folder == folder.id && it.row.id !in snoozed }
                    folder.copy(unread = inside.count { it.row.unread }, total = inside.size)
                },
            )
        }
    }

    override fun mails(folder: Long?, filter: MailFilter, limit: Int): Flow<MailList> =
        combine(known, mails, snoozed) { accounts, mails, snoozed ->
            val wanted = if (folder != null) {
                setOf(folder)
            } else {
                accounts.flatMap { it.folders }.filter { it.role == FolderRole.Inbox }.map { it.id }.toSet()
            }
            val rows = mails.map { it.row }.filter { it.folder in wanted && it.id !in snoozed }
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

    override fun search(words: String, where: Where, limit: Int): Flow<MailList> =
        combine(known, mails) { accounts, mails ->
            val folders = accounts.filter { where !is Where.InAccount || it.id == where.id }.flatMap { it.folders }
            val wanted = folders.filter {
                when {
                    where !is Where.InFolder -> true
                    where.id == null -> it.role == FolderRole.Inbox
                    else -> it.id == where.id
                }
            }.map { it.id }
            val found = mails.filter { mail -> mail.row.folder in wanted && words.split(' ').all { fits(mail, it) } }
            MailList(found.take(limit).map { it.row }, found.count { it.row.unread }, found.size > limit)
        }

    /** A small part of what the real search knows. */
    private fun fits(mail: OpenMail, word: String): Boolean {
        val row = mail.row
        val value = word.substringAfter(':')
        fun has(text: String) = text.contains(value, ignoreCase = true)
        return when (word.substringBefore(':', "").lowercase()) {
            "from" -> has(row.from) || has(mail.fromAddress)
            "to" -> mail.to.any { has(it.name.orEmpty()) || has(it.address) }
            "subject" -> has(row.subject)
            "has" -> row.hasFiles
            "is" -> if (value == "unread") row.unread else row.flagged
            "tag" -> row.tags.any { it.name.equals(value, ignoreCase = true) }
            "after" -> row.date > now - 60 * DAY * (value.removeSuffix("d").toLongOrNull() ?: 1)
            else -> has(row.from) || has(row.subject) || has(mail.html.substringAfter("<body>"))
        }
    }

    override val recentSearches = MutableStateFlow(listOf("printer files", "from:Lotte market"))

    override suspend fun keepSearch(words: String) =
        recentSearches.update { (listOf(words) + (it - words)).take(8) }

    override suspend fun forgetSearch(words: String) = recentSearches.update { it - words }

    override suspend fun open(mail: Long): OpenMail {
        val found = mails.value.find { it.row.id == mail } ?: throw CoreException("This mail is not here any more.")
        return found.copy(picturesHidden = found.picturesHidden && mail !in allowed.value)
    }

    override suspend fun picture(mail: Long, request: String): Picture? =
        if (mail in allowed.value && request == PARCEL_PICTURE) Picture("image/png", PARCEL_PNG) else null

    /** Made-up bytes: the sample mails have names and sizes, no real files. */
    override suspend fun file(mail: Long, index: Int, to: String) {
        val file = open(mail).files.find { it.index == index }
            ?: throw CoreException("That file is no longer in this mail.")
        try {
            File(to).writeBytes(ByteArray(file.size.toInt()))
        } catch (e: IOException) {
            throw CoreException("The file could not be saved: ${e.message}")
        }
    }

    override suspend fun allowPictures(mail: Long) = allowed.update { it + mail }

    override suspend fun setRead(mails: List<Long>, read: Boolean) = change(mails) { it.copy(unread = !read) }

    override suspend fun setFlagged(mails: List<Long>, flagged: Boolean) = change(mails) { it.copy(flagged = flagged) }

    override suspend fun archive(mails: List<Long>) = move(mails, FolderRole.Archive)

    override suspend fun delete(mails: List<Long>) = move(mails, FolderRole.Trash)

    override suspend fun move(mails: List<Long>, folder: Long) = change(mails) { it.copy(folder = folder) }

    override suspend fun setJunk(mails: List<Long>, junk: Boolean) =
        move(mails, if (junk) FolderRole.Junk else FolderRole.Inbox)

    override suspend fun setTag(mails: List<Long>, tag: Tag, on: Boolean) =
        change(mails) { it.copy(tags = if (on) it.tags + tag else it.tags - tag) }

    /** Made-up mail does not come back by itself: a fresh start brings it back. */
    override suspend fun snooze(mails: List<Long>, until: Long) = snoozed.update { it + mails }

    override suspend fun cleanPage(mail: Long): String =
        open(mail).html.replace(Regex("<img[^>]*>| style=\"[^\"]*\""), "")

    private val sent = MutableStateFlow(emptyMap<Long, Draft>())

    override suspend fun newDraft(account: Long?) = Draft(null, account ?: known.value.first().id)

    override suspend fun answer(mail: Long, how: Answer): Draft {
        val found = open(mail)
        val sender = Person(found.row.from, found.fromAddress)
        val forward = how == Answer.Forward
        val subject = found.row.subject.removePrefix("Re: ").removePrefix("Fwd: ")
        return Draft(
            null, found.row.folder / 10,
            to = if (forward) emptyList() else listOf(sender),
            cc = if (how == Answer.ReplyAll) (found.to + found.cc).filter { !it.isMe } else emptyList(),
            subject = (if (forward) "Fwd: " else "Re: ") + subject,
            quote = Quote(found.row.from, plain(found.html)),
            files = if (forward) found.files.map { DraftFile(it.name, it.mime, it.size) } else emptyList(),
            origin = "$how $mail",
        )
    }

    override suspend fun openDraft(mail: Long): Draft {
        val found = open(mail)
        val to = PEOPLE.filter { it.name == found.row.from }
        return Draft(mail, found.row.folder / 10, to, subject = found.row.subject, text = plain(found.html))
    }

    /** The made-up drafts have no signature to swap. */
    override suspend fun changeFrom(draft: Draft, account: Long) = draft.copy(account = account)

    override suspend fun throwAwayOriginal(draft: Draft) = Unit

    override suspend fun saveDraft(draft: Draft): Long {
        val id = draft.id ?: (mails.value.maxOf { it.row.id } + 1)
        val folder = draft.account * 10 + FolderRole.Drafts.ordinal
        val who = draft.to.firstOrNull()?.let { it.name ?: it.address } ?: "Nobody yet"
        val row = MailRow(
            id, folder, who, draft.subject, now, false, false, draft.files.isNotEmpty(), preview = oneLine(draft.text),
        )
        val text = "<p>" + draft.text.replace("&", "&amp;").replace("<", "&lt;").replace("\n", "<br>") + "</p>"
        val mail = OpenMail(row, "", draft.to, draft.cc, page(text), false, emptyList())
        mails.update { all -> listOf(mail) + all.filter { it.row.id != id } }
        return id
    }

    override suspend fun forgetsFile(draft: Draft) =
        draft.files.isEmpty() && listOf("attach", "bijlage").any { draft.text.contains(it, ignoreCase = true) }

    override suspend fun deleteDraft(id: Long) = mails.update { all -> all.filter { it.row.id != id } }

    override suspend fun send(draft: Draft, undoSeconds: Int): Long {
        val id = saveDraft(draft)
        move(listOf(id), FolderRole.Sent)
        val taken = draft.files.map { it.copy(path = null) }
        sent.update { it + (id to draft.copy(id = id, files = taken)) }
        return id
    }

    override suspend fun takeBack(sent: Long): Draft? {
        val draft = this.sent.value[sent] ?: return null
        this.sent.update { it - sent }
        move(listOf(sent), FolderRole.Drafts)
        return draft
    }

    override suspend fun people(part: String): List<Person> = PEOPLE.filter { person ->
        (person.name.orEmpty().split(' ') + person.address).any { it.startsWith(part, ignoreCase = true) }
    }

    override suspend fun findServers(address: String): Servers? {
        val domain = address.substringAfter('@')
        if (domain.startsWith("unknown.")) return null
        return serversOf(domain)
    }

    /** The text "wrong" shows how a code that is not Rustle's looks. */
    override suspend fun scanComputer(qr: String): ComputerLink {
        if (qr == "wrong") throw CoreException("That is not the code Rustle shows.")
        return object : ComputerLink {
            override val code = "123 456"

            override suspend fun receive(): Moved {
                delay(CONFIRMING)
                return Moved(2, emptyList())
            }

            override fun close() = Unit
        }
    }

    private val signInIds = mutableSetOf<SignInProvider>()

    override suspend fun hasSignInIds(with: SignInProvider) = with in signInIds

    override suspend fun saveSignInIds(with: SignInProvider, clientId: String, clientSecret: String?) {
        if (clientId.isBlank()) throw CoreException("Enter the client id.")
        signInIds += with
    }

    override suspend fun addSignedIn(with: SignInProvider, address: String, name: String) {
        if (with !in signInIds) throw CoreException("$with sign-in needs your own app registration first.")
        delay(CONFIRMING)
        if (address == "wrong@example.com") throw CoreException("$with did not let this address sign in.")
        known.update { all ->
            all + account(all.size + 1L, name, address, AccountColour.entries[all.size % 10])
                .copy(password = false, servers = null)
        }
    }

    /** The password "wrong" shows how a refused login looks. */
    override suspend fun addAccount(account: NewAccount) {
        if (account.password == "wrong") throw CoreException("The server does not accept this address and password.")
        known.update { all ->
            all + account(all.size + 1L, account.name, account.address, AccountColour.entries[all.size % 10])
        }
    }

    override suspend fun setName(account: Long, name: String) = change(account) { it.copy(name = name) }

    override suspend fun setColour(account: Long, colour: AccountColour) =
        change(account) { it.copy(colour = colour) }

    override suspend fun setSignature(account: Long, text: String) =
        change(account) { it.copy(signature = text.trim()) }

    /** Here too, the password "wrong" is refused. */
    override suspend fun checkLink(mail: Long, url: String) = LinkCheck(url)

    override suspend fun signInAgain(account: Long) {
        delay(CONFIRMING)
        change(account) { it.copy(needsSignIn = false) }
    }

    override suspend fun signIn(account: Long, password: String, servers: Servers?) {
        if (password == "wrong") throw CoreException("The server does not accept this address and password.")
        if (servers != null) change(account) { it.copy(servers = servers) }
    }

    override suspend fun removeAccount(account: Long) {
        mails.update { all -> all.filter { it.row.folder / 10 != account } }
        known.update { all -> all.filter { it.id != account } }
    }

    private fun change(account: Long, new: (Account) -> Account) =
        known.update { all -> all.map { if (it.id == account) new(it) else it } }

    private fun change(ids: List<Long>, new: (MailRow) -> MailRow) =
        mails.update { all -> all.map { if (it.row.id in ids) it.copy(row = new(it.row)) else it } }

    private fun move(ids: List<Long>, role: FolderRole) =
        change(ids) { it.copy(folder = it.folder / 10 * 10 + role.ordinal) }
}

private val PEOPLE = listOf(
    Person("Lotte Janssens", "lotte@example.com"),
    Person("Thomas Peeters", "thomas@example.com"),
    Person("Sofie Maes", "sofie@example.com"),
    Person("Marc Willems", "marc@example.com"),
)

private fun plain(html: String) = html.substringAfter("<body>").substringBefore("</body>")
    .replace(Regex("</p>|<br>"), "\n").replace(Regex("<[^>]*>"), "").replace("&lt;", "<").replace("&amp;", "&").trim()

private fun oneLine(text: String) = text.split(Regex("\\s+")).filter { it.isNotEmpty() }.joinToString(" ")

private const val HOME = 1L
private const val WORK = 2L
private const val CLUB = 3L

private fun serversOf(domain: String) =
    Servers(Server("imap.$domain", 993, Security.Tls), Server("smtp.$domain", 465, Security.Tls))

/** Folder 23 is the fourth folder of account 2, in the order of [FolderRole]. */
private fun account(id: Long, name: String, address: String, colour: AccountColour, own: List<String> = emptyList()) =
    Account(
        id, name, address, colour,
        folders = FolderRole.entries.filter { it != FolderRole.Other }
            .map { Folder(id * 10 + it.ordinal, it.name, it, 0, 0) } +
            own.mapIndexed { i, text -> Folder(id * 10 + FolderRole.Other.ordinal + i, text, FolderRole.Other, 0, 0) },
        servers = serversOf(address.substringAfter('@')),
    )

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
    val tags: Set<Tag> = emptySet(),
    account: Long = HOME,
    role: FolderRole = FolderRole.Inbox,
    val body: String,
) {
    private val folder = account * 10 + role.ordinal

    fun at(id: Long, now: Long) = OpenMail(
        row = MailRow(
            id, folder, from, subject, now - minutesAgo * 60, unread, flagged, files.isNotEmpty(), tags,
            oneLine(plain(body)),
        ),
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
        "Lotte Janssens", "lotte@example.com", "Saturday plans", 160, unread = true, account = WORK,
        body = "<p>Are we still on for the market? I can bring the big bags.</p><p>Lotte</p>",
    ),
    Sample(
        "City library", "loans@library.example", "Your loan ends in 3 days", 237,
        body = "<p>The book <i>The quiet garden</i> is due back in 3 days.</p>",
    ),
    Sample(
        "Thomas Peeters", "thomas@example.com", "Re: printer files", 312, flagged = true, account = WORK,
        files = listOf(MailFile(0, "bracket.stl", "model/stl", 184_320), MailFile(1, "hook.stl", "model/stl", 96_256)),
        body = "<p>Here are the STL files, the second one needs supports.</p><p>Thomas</p>",
    ),
    Sample(
        "Energy supplier", "billing@energy.example", "Your December bill", 450, tags = setOf(Tag.Money),
        files = listOf(MailFile(0, "bill-december.pdf", "application/pdf", 212_992)),
        body = "<p>Your bill is ready. Payment is collected on 2 January.</p>",
    ),
    Sample(
        "Build server", "builds@example.com", "Nightly build passed", 759, account = WORK,
        body = "<p>All tests passed. Nothing needs your attention.</p>",
    ),
    Sample(
        "Sofie Maes", "sofie@example.com", "Photos from the weekend", DAY,
        files = listOf(MailFile(0, "lake.jpg", "image/jpeg", 2_411_724)),
        body = "<p>Here they are, the one at the lake came out best.</p>",
    ),
    Sample(
        "Hiking club", "news@hiking.example", "New routes for January", 2 * DAY, account = CLUB,
        body = "<p>Three new walks along the river, sign up by Friday.</p>",
    ),
    Sample(
        "Marc Willems", "marc@example.com", "Quick question", 3 * DAY,
        body = "<p>Do you still have the cable I lent you in October?</p>",
    ),
    Sample(
        "Lotte Janssens", "alex@example.com", "Re: Saturday plans", 40, role = FolderRole.Drafts,
        body = "<p>Yes, ten o'clock at the station?</p>",
    ),
    Sample("Nobody yet", "alex@example.com", "Holiday photos", 5 * DAY, role = FolderRole.Drafts, body = "<p></p>"),
)

/** A plain orange square, stretched by the page. */
private val PARCEL_PNG: ByteArray = Base64.getDecoder().decode("iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEElEQVR4nGN4MdEfiBggFAA0UgchWJewIwAAAABJRU5ErkJggg==")

/** Somebody has to walk to the computer first. */
private const val CONFIRMING = 3_000L
