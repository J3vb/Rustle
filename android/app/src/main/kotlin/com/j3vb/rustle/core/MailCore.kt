// The one door between the screens and the mail engine. The screens know nothing else:
// SampleCore answers with made-up mail, the Rust bridge answers with the real thing.
package com.j3vb.rustle.core

import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.StateFlow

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

    /**
     * What the page of [mail] asks for: [request] is the path and query, like `/pic?src=…`.
     * Null when that picture is not there or not allowed. The web view itself never goes online.
     */
    suspend fun picture(mail: Long, request: String): Picture?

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

    /** The servers that go with a mail address, or null when they cannot be guessed. */
    suspend fun findServers(address: String): Servers?

    /** Sign in, and only when that works keep the account and get its mail. */
    suspend fun addAccount(account: NewAccount)
}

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
)

data class MailFile(val index: Int, val name: String, val mime: String, val size: Long)

class Picture(val mime: String, val bytes: ByteArray)
