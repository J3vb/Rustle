// The one door between the screens and the mail engine. The screens know nothing else:
// SampleCore answers with made-up mail, the Rust bridge answers with the real thing.
package com.j3vb.rustle.core

import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.StateFlow

/** Ids are the numbers of the Rust store. Suspend calls throw [CoreException]. */
interface MailCore {
    val sync: StateFlow<SyncStatus>

    /**
     * The newest [limit] mails of a folder, and again each time the store changes.
     * No [folder] means every Inbox together.
     */
    fun mails(folder: Long?, filter: MailFilter, limit: Int): Flow<MailList>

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
}

/** Something did not work. [message] can be shown as it is. */
class CoreException(override val message: String) : Exception(message)

enum class MailFilter { All, Unread, Flagged, HasFiles }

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
    /** The sender's name, or the address when there is no name. */
    val from: String,
    val subject: String,
    /** Unix seconds. */
    val date: Long,
    val unread: Boolean,
    val flagged: Boolean,
    val hasFiles: Boolean,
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
