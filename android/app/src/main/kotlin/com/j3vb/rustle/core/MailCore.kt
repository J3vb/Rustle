// The one door between the screens and the mail engine. The screens know nothing else:
// SampleCore answers with made-up mail, the Rust bridge answers with the real thing.
package com.j3vb.rustle.core

import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.emptyFlow

/** Ids are the numbers of the Rust store. Suspend calls throw [CoreException]. */
interface MailCore {
    val sync: StateFlow<SyncStatus>

    /** Every account with its folders, in the order to show them. */
    val accounts: Flow<List<Account>>

    /**
     * The newest [limit] mails of a folder, and again each time the store changes.
     * No [folder] means every Inbox together.
     */
    fun mails(folder: Long?, filter: MailFilter, limit: Int): Flow<MailList>

    /**
     * The newest [limit] mails that fit [words], and again each time the store changes. The words are those of the
     * desktop (`SearchQuery` in rustle-storage): text, `from:`, `has:file`, `is:unread`, `tag:`, `after:` and so on.
     */
    fun search(words: String, where: Where, limit: Int): Flow<MailList>

    /** The last searches, the newest first. Kept in the encrypted store. */
    val recentSearches: Flow<List<String>>

    suspend fun keepSearch(words: String)

    suspend fun forgetSearch(words: String)

    suspend fun open(mail: Long): OpenMail

    /** Look at the link [url] of [mail] before it goes to the browser. */
    suspend fun checkLink(mail: Long, url: String): LinkCheck

    /**
     * What the page of [mail] asks for: [request] is the path and query, like `/pic?src=…`.
     * Null when that picture is not there or not allowed. The web view itself never goes online.
     */
    suspend fun picture(mail: Long, request: String): Picture?

    /**
     * Fetch the file [index] (see [MailFile]) of [mail] and write it to the path [to].
     * A file that could not be written whole is not left behind.
     */
    suspend fun file(mail: Long, index: Int, to: String)

    /** Get the web pictures of this one mail. [open] it again to show them. */
    suspend fun allowPictures(mail: Long)

    suspend fun setRead(mails: List<Long>, read: Boolean)

    suspend fun setFlagged(mails: List<Long>, flagged: Boolean)

    suspend fun archive(mails: List<Long>)

    /** Move to Trash. */
    suspend fun delete(mails: List<Long>)

    suspend fun move(mails: List<Long>, folder: Long)

    /** To Junk, or back from there to the Inbox. */
    suspend fun setJunk(mails: List<Long>, junk: Boolean)

    suspend fun setTag(mails: List<Long>, tag: Tag, on: Boolean)

    /** Out of the list until then. It comes back in its folder as unread. */
    suspend fun snooze(mails: List<Long>, until: Long)

    /** Only the text of [mail], as a whole page that is as safe as [OpenMail.html]. */
    suspend fun cleanPage(mail: Long): String

    /** An empty mail from [account], or from the first one. Its text can hold the signature. */
    suspend fun newDraft(account: Long?): Draft

    suspend fun answer(mail: Long, how: Answer): Draft

    /** A mail of the Drafts folder, to go on with it. */
    suspend fun openDraft(mail: Long): Draft

    /** [draft] from another account: its signature takes the place of the old one. */
    suspend fun changeFrom(draft: Draft, account: Long): Draft

    /** A draft written elsewhere and never saved here goes to Trash. Nothing happens for any other. */
    suspend fun throwAwayOriginal(draft: Draft)

    /** Keep it in Drafts, in place of the last time. Gives its [Draft.id]. */
    suspend fun saveDraft(draft: Draft): Long

    suspend fun deleteDraft(id: Long)

    /** The mail speaks of an attachment, and nothing is attached. */
    suspend fun forgetsFile(draft: Draft): Boolean

    /**
     * Put it in the outbox, where it waits a moment before it goes out. Gives a number for [takeBack].
     * From then on it is no draft any more. It waits [undoSeconds]; 0 sends it at once.
     */
    suspend fun send(draft: Draft, undoSeconds: Int): Long

    /** Null when it is too late. */
    suspend fun takeBack(sent: Long): Draft?

    /** People from the address book and the mail whose name or address has a word that starts with [part]. */
    suspend fun people(part: String): List<Person>

    /** The servers that go with a mail address, or null when they cannot be guessed. */
    suspend fun findServers(address: String): Servers?

    /** Sign in, and only when that works keep the account and get its mail. */
    suspend fun addAccount(account: NewAccount)

    /** The name that people see on the mail from this account. */
    suspend fun setName(account: Long, name: String)

    suspend fun setColour(account: Long, colour: AccountColour)

    /** The text under new mail from this account. Empty takes it away. */
    suspend fun setSignature(account: Long, text: String)

    /**
     * Sign in with a new [password], and with other [servers] for an account that has its own ([Account.servers]).
     * Nothing changes when that does not work. Another incoming server means that all mail is fetched again.
     */
    suspend fun signIn(account: Long, password: String, servers: Servers?)

    /**
     * Sign a Gmail or Outlook account in again: the browser opens and this waits. Its mail,
     * drafts and unsent mail stay. Cancel the call to give up.
     */
    suspend fun signInAgain(account: Long)

    /** Off this phone, with its mail, its drafts and what was not sent yet. The mail on the server stays. */
    suspend fun removeAccount(account: Long)

    /** Whether the user's own sign-in ids for Google or Microsoft are on this phone. */
    suspend fun hasSignInIds(with: SignInProvider): Boolean

    /** Keep those ids (docs/oauth-setup.md). Google needs a secret, Microsoft has none. */
    suspend fun saveSignInIds(with: SignInProvider, clientId: String, clientSecret: String?)

    /**
     * Add a Gmail or Outlook account: the browser opens and this waits until the user
     * signed in there. Cancel the call to give up.
     */
    suspend fun addSignedIn(with: SignInProvider, address: String, name: String)

    /** Connect to the computer that shows the QR code [qr]. It holds a key: never log it. */
    suspend fun scanComputer(qr: String): ComputerLink

    /** What went wrong on its own, like a mail that could not be sent. Texts that can be shown. */
    val problems: Flow<String>
        get() = emptyFlow()

    /** One look for new mail in every account. Returns when what came in has been told. */
    suspend fun checkMail() {}

    /** Ask the server for mail older than the phone has of [folder], or of every Inbox. The lists follow. */
    suspend fun loadOlder(folder: Long?) {}

    /** Look for new mail now. */
    suspend fun refresh() {}

    /** The app is gone: stop talking to the servers. */
    suspend fun shutdown() {}
}

/** The line to the computer, while it shows its QR code. */
interface ComputerLink {
    /** The 6 digits, as the computer shows them. */
    val code: String

    /** Wait for Confirm on the computer and save what comes over. */
    suspend fun receive(): Moved

    /** Hang up, also while [receive] waits. */
    fun close()
}

/** [missed] has a line that can be shown for every account that was not added. */
data class Moved(val added: Int, val missed: List<String>)

enum class SignInProvider { Google, Microsoft }

/** Something did not work. [message] can be shown as it is. */
class CoreException(override val message: String) : Exception(message)

/** The ten colours of the desktop. */
enum class AccountColour { Amber, Orange, Red, Pink, Purple, Blue, Sky, Teal, Green, Grey }

data class Account(
    val id: Long,
    val name: String,
    val address: String,
    val colour: AccountColour,
    val folders: List<Folder>,
    /** False for an account that signs in in the browser. */
    val password: Boolean = true,
    /** Null when they cannot be changed, because they go with the address. */
    val servers: Servers? = null,
    val signature: String = "",
    /** Its login was turned down: no mail comes or goes until the user signs in again. */
    val needsSignIn: Boolean = false,
)

enum class FolderRole { Inbox, Drafts, Sent, Archive, Junk, Trash, Other }

data class Folder(
    val id: Long,
    val name: String,
    val role: FolderRole,
    val unread: Int,
    val total: Int,
    /** How many folders it is inside of. */
    val depth: Int = 0,
    /** False for a folder that only holds other folders. */
    val holdsMail: Boolean = true,
)

enum class Security { Tls, StartTls }

data class Server(val host: String, val port: Int, val security: Security)

data class Servers(val incoming: Server, val outgoing: Server)

/** Not a data class, so the password cannot end up in a log by printing it. */
class NewAccount(val address: String, val password: String, val name: String, val servers: Servers)

sealed interface Where {
    data object Everywhere : Where

    data class InAccount(val id: Long) : Where

    /** No [id] means every Inbox together. */
    data class InFolder(val id: Long?) : Where
}

enum class MailFilter { All, Unread, Flagged, HasFiles }

/** The nine colour tags of the desktop, in the same order. */
enum class Tag { Urgent, Work, Personal, ToDo, Later, Waiting, Family, Money, Travel }

/** Times are Unix seconds. */
data class SyncStatus(
    val running: Boolean = false,
    val lastCheck: Long? = null,
    val nextCheck: Long? = null,
    val error: String? = null,
    val needsSignIn: Boolean = false,
)

/** A mail that just came in. [account] is the name of the account it came to. */
data class Arrival(val id: Long, val account: String, val from: String, val subject: String)

data class MailList(
    val rows: List<MailRow>,
    /** Unread mail in the whole folder, whatever the filter. */
    val unread: Int,
    /** The phone has more that fits this question: ask again with a higher limit. */
    val hasMore: Boolean,
)

data class MailRow(
    val id: Long,
    val folder: Long,
    /** The sender's name, or the address when there is no name. In Sent and Drafts: who it goes to. */
    val from: String,
    val subject: String,
    /** Unix seconds. */
    val date: Long,
    val unread: Boolean,
    val flagged: Boolean,
    val hasFiles: Boolean,
    val tags: Set<Tag> = emptySet(),
    /** The start of the text, on one line. Empty as long as the mail is not on the phone. */
    val preview: String = "",
)

data class Person(val name: String?, val address: String, val isMe: Boolean = false)

data class OpenMail(
    val row: MailRow,
    val fromAddress: String,
    val to: List<Person>,
    val cc: List<Person>,
    /** A whole page, made safe by the core (`safe_page` in rustle-protocol). */
    val html: String,
    /** The mail has web pictures that were not asked for. */
    val picturesHidden: Boolean,
    val files: List<MailFile>,
    /** Why this mail looks like a scam, one sentence each. Empty when nothing was found. */
    val scam: List<String> = emptyList(),
)

/**
 * [address] is what to open, or null when it may not be opened. With [reasons], ask first and
 * show [site], where it really goes.
 */
data class LinkCheck(val address: String?, val site: String = "", val reasons: List<String> = emptyList())

data class MailFile(val index: Int, val name: String, val mime: String, val size: Long)

enum class Answer { Reply, ReplyAll, Forward }

data class Draft(
    /** Null as long as it was never saved. */
    val id: Long?,
    val account: Long,
    val to: List<Person> = emptyList(),
    val cc: List<Person> = emptyList(),
    val bcc: List<Person> = emptyList(),
    val subject: String = "",
    val text: String = "",
    /** The parts of [text] that do not look plain, in order and not overlapping. */
    val styled: List<StyledPart> = emptyList(),
    /** The mail it answers or passes on. It goes along under the text. */
    val quote: Quote? = null,
    val files: List<DraftFile> = emptyList(),
    /** For the core alone: which mail it answers or passes on. The screens hand it back as they got it. */
    val origin: String? = null,
)

/** From the letter [start] up to [end]. [link] is a whole `https:`, `http:` or `mailto:` address. */
data class StyledPart(
    val start: Int,
    val end: Int,
    val bold: Boolean = false,
    val italic: Boolean = false,
    val underline: Boolean = false,
    val link: String? = null,
)

data class Quote(val from: String, val text: String)

/**
 * [path]: a copy that this app made of a file on the phone. [MailCore.saveDraft] and [MailCore.send] take in what is
 * in it, because the app deletes it afterwards. Null when the core has the file already.
 */
data class DraftFile(val name: String, val mime: String, val size: Long, val path: String? = null)

class Picture(val mime: String, val bytes: ByteArray)
