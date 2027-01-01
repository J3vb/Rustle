// The real [MailCore]: it turns the screens' questions into calls on the Rust core. No Android in here.
package com.j3vb.rustle.core

import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.flowOn
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.withContext
import uniffi.rustle_mobile.CoreListener
import uniffi.rustle_mobile.MailboxInterface
import uniffi.rustle_mobile.NewMailInfo
import uniffi.rustle_mobile.SearchPlace
import uniffi.rustle_mobile.ServerSecurity
import uniffi.rustle_mobile.SignInProvider as RustSignIn
import uniffi.rustle_mobile.CoreException as RustException
import uniffi.rustle_mobile.Answer as RustAnswer
import uniffi.rustle_mobile.Draft as RustDraft
import uniffi.rustle_mobile.DraftFile as RustDraftFile
import uniffi.rustle_mobile.StyledPart as RustStyledPart
import uniffi.rustle_mobile.Filter as RustFilter
import uniffi.rustle_mobile.MailList as RustMailList
import uniffi.rustle_mobile.MailRow as RustMailRow
import uniffi.rustle_mobile.NewAccount as RustNewAccount
import uniffi.rustle_mobile.OpenMail as RustOpenMail
import uniffi.rustle_mobile.Person as RustPerson
import uniffi.rustle_mobile.Quote as RustQuote
import uniffi.rustle_mobile.Server as RustServer
import uniffi.rustle_mobile.Servers as RustServers
import uniffi.rustle_mobile.SyncStatus as RustStatus
import uniffi.rustle_mobile.Tag as RustTag

/**
 * [open] makes the mailbox; it runs away from the screen, because it opens the encrypted store.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class BridgeCore(
    open: (CoreListener) -> MailboxInterface,
    private val io: CoroutineDispatcher = Dispatchers.IO,
    /** Show a web page in the phone's browser; false when there is none. */
    private val browse: (String) -> Boolean = { false },
    /** New mail. Done before [checkMail] returns. */
    private val tell: (List<Arrival>) -> Unit = {},
    /** True when it kept a problem to tell about later, because no window shows. */
    private val keep: (String) -> Boolean = { false },
) : MailCore, CoreListener {
    /** Goes up each time the store changed, so the lists are read again. */
    private val version = MutableStateFlow(0L)
    private val status = MutableStateFlow(SyncStatus())
    private val failures = Channel<String>(Channel.BUFFERED)
    private val opened = CoroutineScope(SupervisorJob() + io).async {
        try {
            open(this@BridgeCore).also { status.value = it.status().toScreen() }
        } catch (e: Throwable) {
            val why = "Rustle could not open its mail: ${reason(e)}"
            failures.trySend(why)
            throw CoreException(why)
        }
    }

    override val sync: StateFlow<SyncStatus> = status

    override val problems: Flow<String> = failures.receiveAsFlow()

    override fun changed() = version.update { it + 1 }

    override fun sync(status: uniffi.rustle_mobile.SyncStatus) {
        this.status.value = status.toScreen()
    }

    override fun newMail(mail: List<NewMailInfo>) {
        val names = runCatching { opened.getCompleted().accounts().associate { it.id to it.name } }.getOrDefault(emptyMap())
        tell(mail.map { Arrival(it.id, names[it.account].orEmpty(), it.from, it.subject) })
    }

    override suspend fun checkMail() {
        ask { checkMail() }
    }

    override fun openBrowser(url: String): Boolean = browse(url)

    override fun failed(what: String) {
        if (!keep(what)) failures.trySend(what)
    }

    private suspend fun <T> ask(question: suspend MailboxInterface.() -> T): T = withContext(io) {
        val mailbox = opened.await()
        try {
            mailbox.question()
        } catch (e: RustException) {
            throw CoreException(reason(e))
        }
    }

    /** The answer now, and again after every change. */
    private fun <T> watch(question: MailboxInterface.() -> T): Flow<T> =
        version.map { ask { question() } }.flowOn(io)

    override suspend fun scanComputer(qr: String): ComputerLink {
        val link = ask { scanComputer(qr) }
        return object : ComputerLink {
            override val code = link.code()

            override suspend fun receive(): Moved {
                val moved = try {
                    withContext(io) { link.receive() }
                } catch (e: RustException) {
                    throw CoreException(reason(e))
                }
                changed()
                return Moved(moved.added.toInt(), moved.missed)
            }

            override fun close() = link.cancel()
        }
    }

    override val accounts: Flow<List<Account>> = watch {
        accounts().map { account ->
            Account(
                account.id,
                account.name,
                account.email,
                // The chosen colour, or one by number, so it stays the same when another account goes.
                AccountColour.entries.find { it.name == account.colour }
                    ?: AccountColour.entries[(account.id - 1).mod(AccountColour.entries.size)],
                folders(account.id).map {
                    Folder(
                        it.id,
                        it.name,
                        role(it.role),
                        it.unread.toInt(),
                        it.total.toInt(),
                        it.depth.toInt(),
                        it.selectable,
                    )
                },
                account.password,
                account.servers?.toScreen(),
                account.signature,
                account.needsSignIn,
            )
        }
    }.catch { if (it !is CoreException) throw it }

    override fun mails(folder: Long?, filter: MailFilter, limit: Int): Flow<MailList> = watch {
        val wanted = when (filter) {
            MailFilter.All -> RustFilter.ALL
            MailFilter.Unread -> RustFilter.UNREAD
            MailFilter.Flagged -> RustFilter.FLAGGED
            MailFilter.HasFiles -> RustFilter.HAS_FILES
        }
        mails(folder, wanted, limit.toUInt()).toScreen()
    }

    override fun search(words: String, where: Where, limit: Int): Flow<MailList> = watch {
        val place = when (where) {
            Where.Everywhere -> SearchPlace.Everywhere
            is Where.InAccount -> SearchPlace.Account(where.id)
            is Where.InFolder -> SearchPlace.Folder(where.id)
        }
        search(words, place, limit.toUInt()).toScreen()
    }

    override val recentSearches: Flow<List<String>> = watch { recentSearches() }.catch {
        if (it !is CoreException) throw it
    }

    override suspend fun keepSearch(words: String) {
        ask { keepSearch(words) }
        changed()
    }

    override suspend fun forgetSearch(words: String) {
        ask { forgetSearch(words) }
        changed()
    }

    override suspend fun open(mail: Long): OpenMail = ask { openMail(mail).toScreen() }

    override suspend fun checkLink(mail: Long, url: String): LinkCheck =
        ask { checkLink(mail, url).let { LinkCheck(it.address, it.site, it.reasons) } }

    override suspend fun picture(mail: Long, request: String): Picture? =
        ask { picture(mail, request)?.let { Picture(it.mime, it.data) } }

    override suspend fun file(mail: Long, index: Int, to: String) = ask { saveFile(mail, index.toUInt(), to) }

    override suspend fun allowPictures(mail: Long) = ask { showPictures(mail) }

    override suspend fun setRead(mails: List<Long>, read: Boolean) = ask { setRead(mails, read) }

    override suspend fun setFlagged(mails: List<Long>, flagged: Boolean) = ask { setFlagged(mails, flagged) }

    override suspend fun archive(mails: List<Long>) = ask { archive(mails) }

    override suspend fun delete(mails: List<Long>) = ask { delete(mails) }

    override suspend fun move(mails: List<Long>, folder: Long) = ask { moveTo(mails, folder) }

    override suspend fun setJunk(mails: List<Long>, junk: Boolean) = ask { setJunk(mails, junk) }

    override suspend fun setTag(mails: List<Long>, tag: Tag, on: Boolean) =
        ask { setTag(mails, RustTag.entries[tag.ordinal], on) }

    override suspend fun snooze(mails: List<Long>, until: Long) = ask { snooze(mails, until) }

    override suspend fun cleanPage(mail: Long): String = ask { cleanPage(mail) }

    override suspend fun newDraft(account: Long?): Draft = ask { newDraft(account).toScreen() }

    override suspend fun answer(mail: Long, how: Answer): Draft = ask {
        val kind = when (how) {
            Answer.Reply -> RustAnswer.REPLY
            Answer.ReplyAll -> RustAnswer.REPLY_ALL
            Answer.Forward -> RustAnswer.FORWARD
        }
        answer(mail, kind).toScreen()
    }

    override suspend fun openDraft(mail: Long): Draft = ask { openDraft(mail).toScreen() }

    override suspend fun changeFrom(draft: Draft, account: Long): Draft =
        ask { changeFrom(draft.toRust(), account).toScreen() }

    override suspend fun throwAwayOriginal(draft: Draft) = ask { throwAwayOriginal(draft.toRust()) }

    override suspend fun saveDraft(draft: Draft): Long = ask { saveDraft(draft.toRust()) }

    override suspend fun deleteDraft(id: Long) = ask { deleteDraft(id) }

    override suspend fun forgetsFile(draft: Draft): Boolean = ask { forgetsFile(draft.toRust()) }

    override suspend fun send(draft: Draft, undoSeconds: Int): Long =
        ask { sendDraft(draft.toRust(), undoSeconds.toUInt()) }

    override suspend fun takeBack(sent: Long): Draft? = ask { takeBack(sent)?.toScreen() }

    override suspend fun people(part: String): List<Person> = ask { people(part).map { it.toScreen() } }

    override suspend fun findServers(address: String): Servers? = ask {
        findServers(address)?.toScreen()
    }

    override suspend fun hasSignInIds(with: SignInProvider): Boolean = ask { hasSignInIds(with.toRust()) }

    override suspend fun saveSignInIds(with: SignInProvider, clientId: String, clientSecret: String?) =
        ask { saveSignInIds(with.toRust(), clientId, clientSecret) }

    override suspend fun addSignedIn(with: SignInProvider, address: String, name: String) {
        ask { addSignedIn(with.toRust(), address, name) }
    }

    override suspend fun addAccount(account: NewAccount) {
        ask {
            addAccount(
                RustNewAccount(
                    name = account.name,
                    email = account.address,
                    password = account.password,
                    imap = account.servers.incoming.toRust(),
                    smtp = account.servers.outgoing.toRust(),
                ),
            )
        }
        changed()
    }

    override suspend fun setName(account: Long, name: String) {
        ask { setAccountName(account, name) }
        changed()
    }

    override suspend fun setColour(account: Long, colour: AccountColour) {
        ask { setAccountColour(account, colour.name) }
        changed()
    }

    override suspend fun setSignature(account: Long, text: String) {
        ask { setAccountSignature(account, text) }
        changed()
    }

    override suspend fun signIn(account: Long, password: String, servers: Servers?) {
        ask { signIn(account, password, servers?.let { RustServers(it.incoming.toRust(), it.outgoing.toRust()) }) }
        changed()
    }

    override suspend fun signInAgain(account: Long) {
        ask { signInAgain(account) }
        changed()
    }

    override suspend fun removeAccount(account: Long) {
        ask { removeAccount(account) }
        changed()
    }

    override suspend fun loadOlder(folder: Long?) = ask { loadOlder(folder) }

    override suspend fun refresh() {
        try {
            ask { syncNow() }
        } catch (e: CoreException) {
            failures.trySend(e.message)
        }
    }

    override suspend fun shutdown() {
        try {
            ask { shutdown() }
        } catch (_: CoreException) {
            // It never opened, so there is nothing to stop.
        }
    }
}

private fun reason(e: Throwable): String = if (e is RustException.Failed) e.reason else e.message ?: e.toString()

private fun role(name: String?) = when (name) {
    "inbox" -> FolderRole.Inbox
    "drafts" -> FolderRole.Drafts
    "sent" -> FolderRole.Sent
    "archive", "all" -> FolderRole.Archive
    "junk" -> FolderRole.Junk
    "trash" -> FolderRole.Trash
    else -> FolderRole.Other
}

private fun RustStatus.toScreen() = SyncStatus(running, lastCheck, nextCheck, error, needsSignIn)

private fun RustMailList.toScreen() = MailList(rows.map { it.toScreen() }, unread.toInt(), hasMore)

private fun RustMailRow.toScreen() = MailRow(
    id,
    folderId,
    from,
    subject,
    date,
    unread,
    flagged,
    hasFiles,
    tags.map { Tag.entries[it.ordinal] }.toSet(),
    preview,
)

private fun RustPerson.toScreen() = Person(name, address, isMe)

private fun Person.toRust() = RustPerson(name, address, isMe)

private fun RustOpenMail.toScreen() = OpenMail(
    row.toScreen(),
    fromAddress,
    to.map { it.toScreen() },
    cc.map { it.toScreen() },
    html,
    picturesHidden,
    files.map { MailFile(it.index.toInt(), it.name, it.mime, it.size.toLong()) },
    scam,
)

private fun RustDraft.toScreen() = Draft(
    id,
    account,
    to.map { it.toScreen() },
    cc.map { it.toScreen() },
    bcc.map { it.toScreen() },
    subject,
    text,
    styled.map { StyledPart(it.start.toInt(), it.end.toInt(), it.bold, it.italic, it.underline, it.link) },
    quote?.let { Quote(it.from, it.text) },
    files.map { DraftFile(it.name, it.mime, it.size.toLong(), it.path) },
    origin,
)

private fun Draft.toRust() = RustDraft(
    id = id,
    account = account,
    to = to.map { it.toRust() },
    cc = cc.map { it.toRust() },
    bcc = bcc.map { it.toRust() },
    subject = subject,
    text = text,
    styled = styled.map {
        RustStyledPart(it.start.toUInt(), it.end.toUInt(), it.bold, it.italic, it.underline, it.link)
    },
    quote = quote?.let { RustQuote(it.from, it.text) },
    files = files.map { RustDraftFile(it.name, it.mime, it.size.toULong(), it.path) },
    origin = origin,
)

private fun RustServers.toScreen() = Servers(imap.toScreen(), smtp.toScreen())

private fun RustServer.toScreen() =
    Server(host, port.toInt(), if (security == ServerSecurity.TLS) Security.Tls else Security.StartTls)

private fun Server.toRust() = RustServer(
    host,
    port.toUShort(),
    if (security == Security.Tls) ServerSecurity.TLS else ServerSecurity.START_TLS,
)

private fun SignInProvider.toRust() = when (this) {
    SignInProvider.Google -> RustSignIn.GOOGLE
    SignInProvider.Microsoft -> RustSignIn.MICROSOFT
}
