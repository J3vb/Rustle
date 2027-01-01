// What the screens show and what a tap does. No Android in here, so it is tested on the PC.
package com.j3vb.rustle

import com.j3vb.rustle.core.Account
import com.j3vb.rustle.core.Answer
import com.j3vb.rustle.core.CoreException
import com.j3vb.rustle.core.Draft
import com.j3vb.rustle.core.DraftFile
import com.j3vb.rustle.core.Folder
import com.j3vb.rustle.core.FolderRole
import com.j3vb.rustle.core.LinkCheck
import com.j3vb.rustle.core.MailCore
import com.j3vb.rustle.core.MailFilter
import com.j3vb.rustle.core.MailList
import com.j3vb.rustle.core.MailRow
import com.j3vb.rustle.core.OpenMail
import com.j3vb.rustle.core.Picture
import com.j3vb.rustle.core.SyncStatus
import com.j3vb.rustle.core.Tag
import java.io.File
import java.io.IOException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.flatMapLatest
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch

private const val PAGE = 200
private const val READ_PAUSE = 2_000L
private const val PULL_SHOWN = 800L

/** Which mail is asked for. No folder means every Inbox together. */
data class Asked(val folder: Long? = null, val filter: MailFilter = MailFilter.All, val limit: Int = PAGE)

/** A short message, with a button when [action] has a name. */
class Notice(
    val text: String,
    val action: String? = null,
    /** In milliseconds, when it has to stay exactly this long. */
    val stays: Long? = null,
    val onAction: () -> Unit = {},
) {
    /** When one that [stays] has to go, in the time of [AppModel]'s clock. */
    var until = 0L
}

/** What came back, with the question it answers. */
data class Shown(val asked: Asked, val list: MailList)

/** The mail on the reading screen. The top is there at once, [mail] a moment later. */
data class Reading(
    val row: MailRow,
    val mail: OpenMail? = null,
    val error: String? = null,
    /** The clean view: the page with only the text. Null for the original look. */
    val clean: OpenMail? = null,
    /** The user said this one is not a scam: its warning stays away until Rustle restarts. */
    val trusted: Boolean = false,
)

private fun Shown.without(gone: Map<Long, Long>): Shown {
    if (gone.isEmpty()) return this
    val (away, rows) = list.rows.partition { gone[it.id] == it.folder }
    val unread = (list.unread - away.count { it.unread }).coerceAtLeast(0)
    return Shown(asked, MailList(rows, unread, list.hasMore))
}

@OptIn(ExperimentalCoroutinesApi::class)
class AppModel(
    private val core: MailCore,
    private val scope: CoroutineScope,
    file: SettingsFile = InMemory(),
    updater: Updater = NoUpdates,
    private val clock: () -> Long = System::currentTimeMillis,
) {
    val settings = SettingsModel(file)
    val updates = UpdateModel(updater, scope, settings, clock)

    private val asked = MutableStateFlow(Asked())
    private val open = MutableStateFlow<Reading?>(null)
    private val said = Channel<Notice>(Channel.CONFLATED)
    private val add = MutableStateFlow<AddAccount?>(null)
    private val pen = MutableStateFlow<WriteModel?>(null)
    private val finding = MutableStateFlow<SearchModel?>(null)
    private val edit = MutableStateFlow<EditAccount?>(null)
    private var opening: Job? = null
    private var lasting: Notice? = null
    private val odd = MutableStateFlow<LinkCheck?>(null)
    private val notScams = mutableSetOf<Long>()
    private val signing = MutableStateFlow<Long?>(null)
    private var signingIn: Job? = null

    /** A tapped link that looks wrong: it waits for the user's choice. */
    val linkWarning: StateFlow<LinkCheck?> = odd.asStateFlow()

    /** The account that waits for its sign-in in the browser. */
    val signingAgain: StateFlow<Long?> = signing.asStateFlow()

    /** The list the open mail was opened from, for swiping to the one next to it. */
    private var trail = emptyList<MailRow>()
    private val pulled = MutableStateFlow(false)

    /** The list was pulled down and Rustle is looking for mail. */
    val pulling: StateFlow<Boolean> = pulled.asStateFlow()

    /** The mail that is being written. */
    val writing: StateFlow<WriteModel?> = pen.asStateFlow()
    val search: StateFlow<SearchModel?> = finding.asStateFlow()

    /** The screens to add an account, while they are open. */
    val adding: StateFlow<AddAccount?> = add.asStateFlow()

    /** The page of one account, while it is open. */
    val editing: StateFlow<EditAccount?> = edit.asStateFlow()

    /** What the list is about, also before its mail is there. */
    val place: StateFlow<Asked> = asked.asStateFlow()

    /** Null until the store has answered. */
    val accounts: StateFlow<List<Account>?> = core.accounts.stateIn(scope, SharingStarted.Eagerly, null)
    val triage = Triage(core, scope, ::roleOfFolder, ::say)
    val list: StateFlow<Shown?> =
        asked.flatMapLatest { now ->
            core.mails(now.folder, now.filter, now.limit)
                .map { Shown(now, it) }
                .catch { if (it is CoreException) say(it.message) else throw it }
        }.combine(triage.gone) { shown, gone -> shown.without(gone) }
            .stateIn(scope, SharingStarted.Eagerly, null)
    val sync: StateFlow<SyncStatus> = core.sync
    val reading: StateFlow<Reading?> = open.asStateFlow()

    /** Short messages for the bottom of the screen. */
    val notices: Flow<Notice> = said.receiveAsFlow()

    init {
        // Without an account there is only one thing to do.
        scope.launch {
            accounts.collect {
                if (it != null && it.isEmpty() && add.value == null) {
                    add.value = AddAccount(core, scope, first = true, close = { add.value = null }, say = ::say)
                }
            }
        }
    }

    fun say(text: String) = say(Notice(text))

    private fun say(notice: Notice) {
        notice.stays?.let { notice.until = clock() + it }
        // A newer notice takes the place of the one that was there.
        lasting = notice.takeIf { it.stays != null }
        said.trySend(notice)
    }

    /** The notice with a set time that still had time left, for a screen that was made again. */
    fun held(): Notice? = lasting?.takeIf { left(it) > 0 }

    fun left(notice: Notice): Long = notice.until - clock()

    /** [notice] was answered, or its time is over. */
    fun done(notice: Notice) {
        if (lasting === notice) lasting = null
    }

    /** [copy] brings in the picked files. They go to the mail that was open when they were picked, or nowhere. */
    fun attach(copy: suspend () -> List<DraftFile>) {
        val mail = pen.value
        mail?.adding(true)
        scope.launch {
            try {
                val files = copy()
                if (mail != null && pen.value === mail && !mail.writing.value.busy) {
                    mail.attach(files)
                } else {
                    files.forEach { file -> file.path?.let { File(it).delete() } }
                    say("The file was not added. Add it again.")
                }
            } catch (e: IOException) {
                say(e.message ?: PickedFiles.UNREADABLE)
            } finally {
                mail?.adding(false)
            }
        }
    }

    /** A new mail, from the account of the open folder. */
    fun write() = write {
        val folder = asked.value.folder
        core.newDraft(accounts.value.orEmpty().find { all -> all.folders.any { it.id == folder } }?.id)
    }

    fun answer(how: Answer) {
        val id = open.value?.row?.id ?: return
        write { core.answer(id, how) }
    }

    private fun write(draft: suspend () -> Draft) = attempt { show(draft()) }

    private fun show(draft: Draft) {
        triage.unpick()
        // Undo can bring back a mail while the next one is being written.
        pen.value?.keepNow()
        pen.value = WriteModel(core, scope, draft, close = { pen.value = null }, say = ::say, reopen = ::show) { settings.settings.value.undoSend }
    }

    fun show(filter: MailFilter) {
        val now = asked.value
        if (filter == now.filter) return
        triage.unpick()
        asked.value = Asked(now.folder, filter)
    }

    fun goTo(folder: Long?) {
        if (folder == asked.value.folder) return
        triage.unpick()
        asked.value = Asked(folder)
    }

    /** The list was pulled down. The circle stays long enough to be seen. */
    fun pullToRefresh() {
        if (pulled.value) return
        pulled.value = true
        scope.launch {
            try {
                core.refresh()
                delay(PULL_SHOWN)
                core.sync.first { !it.running }
            } finally {
                pulled.value = false
            }
        }
    }

    fun addAccount() {
        add.value = AddAccount(core, scope, first = false, close = { add.value = null }, say = ::say)
    }

    fun editAccount(account: Account) {
        edit.value = EditAccount(core, scope, account, close = { edit.value = null }, gone = ::left, say = ::say)
    }

    /** [account] is off the phone: nothing on the screen may still be about it. */
    private fun left(account: Account) {
        edit.value = null
        if (account.folders.any { it.id == asked.value.folder }) asked.value = Asked()
        if (accounts.value.orEmpty().none { it.id != account.id }) settings.close()
        say("${account.name} is removed from this phone.")
    }

    /** Gmail or Outlook: opens the browser. Asked again, the last try is given up. */
    fun signInAgain(account: Account) {
        signingIn?.cancel()
        signing.value = account.id
        signingIn = scope.launch {
            try {
                core.signInAgain(account.id)
                say("Signed in.")
            } catch (e: CoreException) {
                say(e.message)
            } finally {
                // A newer try has taken over when this one was cancelled.
                if (isActive) signing.value = null
            }
        }
    }

    /** A link of the open mail was tapped. [go] opens it, at once when nothing is wrong with it. */
    fun tapLink(url: String, go: (String) -> Unit) {
        val id = open.value?.row?.id ?: return
        attempt {
            val check = core.checkLink(id, url)
            // Another mail can be open by now.
            if (open.value?.row?.id != id) return@attempt
            val address = check.address
            when {
                address == null -> say("This link can not be opened.")
                check.reasons.isEmpty() -> go(address)
                else -> odd.value = check
            }
        }
    }

    fun closeLinkWarning() {
        odd.value = null
    }

    fun notAScam() {
        val id = open.value?.row?.id ?: return
        notScams += id
        change(id) { it.copy(trusted = true) }
    }

    /** Whether there is a Junk folder for this mail to go to. */
    fun canJunk(row: MailRow): Boolean {
        val account = accounts.value.orEmpty().find { all -> all.folders.any { it.id == row.folder } }
        return !isJunk(row) && account?.folders.orEmpty().any { it.role == FolderRole.Junk && it.holdsMail }
    }

    fun startSearch() {
        triage.unpick()
        finding.value = SearchModel(core, scope, asked.value.folder, ::say)
    }

    fun endSearch() {
        finding.value = null
    }

    /** The end of the list is on the screen. */
    fun loadMore() {
        val shown = list.value ?: return
        // Not while the last question is still waiting for its answer.
        if (shown.asked != asked.value || !shown.list.hasMore) return
        // The phone has no more than this: the rest is still on the server.
        if (shown.list.rows.size < shown.asked.limit) return attempt { core.loadOlder(shown.asked.folder) }
        asked.value = shown.asked.copy(limit = shown.asked.limit + PAGE)
    }

    fun open(row: MailRow) {
        if (roleOf(row) == FolderRole.Drafts) return write { core.openDraft(row.id) }
        trail = listed()
        show(row)
    }

    /** The mail [step] places further down the list than the open one, or null at its ends. */
    fun neighbour(step: Int): MailRow? {
        val id = open.value?.row?.id ?: return null
        // More mail can have come in, or the next page of it.
        val now = listed()
        if (now.any { it.id == id }) trail = now
        var at = trail.indexOfFirst { it.id == id }
        if (at < 0) return null
        // A draft is written on, not read: swiping goes past it.
        do at += step while (at in trail.indices && roleOf(trail[at]) == FolderRole.Drafts)
        return trail.getOrNull(at)
    }

    fun openNeighbour(step: Int) {
        val row = neighbour(step) ?: return
        show(row)
        if (neighbour(1) == null) {
            if (finding.value != null) finding.value?.loadMore() else loadMore()
        }
    }

    private fun listed(): List<MailRow> {
        val search = finding.value
        return if (search != null) search.found.value?.list?.rows.orEmpty() else list.value?.list?.rows.orEmpty()
    }

    private fun show(row: MailRow) {
        odd.value = null
        open.value = Reading(row, trusted = row.id in notScams)
        load(row)
    }

    fun close() {
        opening?.cancel()
        odd.value = null
        open.value = null
    }

    /** Called by the web view on a thread of its own. */
    suspend fun picture(mail: Long, request: String): Picture? =
        try {
            core.picture(mail, request)
        } catch (_: CoreException) {
            null
        }

    fun showPictures() {
        val row = open.value?.row ?: return
        attempt {
            core.allowPictures(row.id)
            open.value?.row?.takeIf { it.id == row.id }?.let(::load)
        }
    }

    fun toggleFlag() {
        val row = open.value?.row ?: return
        attempt {
            core.setFlagged(listOf(row.id), !row.flagged)
            change(row.id) { it.copy(row = it.row.copy(flagged = !row.flagged)) }
        }
    }

    fun archive() = leaveWith { core.archive(listOf(it)) }

    fun delete() = leaveWith { core.delete(listOf(it)) }

    fun markUnread() = leaveWith { core.setRead(listOf(it), false) }

    fun move(folder: Folder) = leaveWith("Moved to ${folder.name}.") { core.move(listOf(it), folder.id) }

    fun junk(on: Boolean) = leaveWith(if (on) "Moved to Junk." else "Moved to the Inbox.") {
        core.setJunk(listOf(it), on)
    }

    /** [back] is the time in words, for the notice. */
    fun snooze(until: Long, back: String) = leaveWith("Back on $back.") { core.snooze(listOf(it), until) }

    fun tag(tag: Tag, on: Boolean) {
        val id = open.value?.row?.id ?: return
        attempt {
            core.setTag(listOf(id), tag, on)
            change(id) { it.copy(row = it.row.copy(tags = if (on) it.row.tags + tag else it.row.tags - tag)) }
        }
    }

    fun cleanView(on: Boolean) {
        val mail = open.value?.mail ?: return
        attempt {
            val clean = if (on) mail.copy(html = core.cleanPage(mail.row.id), picturesHidden = false) else null
            change(mail.row.id) { it.copy(clean = clean) }
        }
    }

    /** Where the open mail can go: its own account, but not where it is, and not between what you wrote. */
    fun otherFolders(row: MailRow): List<Folder> {
        val account = accounts.value.orEmpty().find { all -> all.folders.any { it.id == row.folder } }
        return account?.folders.orEmpty().filter {
            it.holdsMail && it.id != row.folder && it.role != FolderRole.Drafts && it.role != FolderRole.Sent
        }
    }

    /** Where all of [rows] can go: nowhere when they are of more than one account. */
    fun foldersFor(rows: List<MailRow>): List<Folder> {
        val each = rows.distinctBy { it.folder }.map { otherFolders(it) }
        return each.firstOrNull().orEmpty().filter { folder -> each.all { folder in it } }
    }

    fun isJunk(row: MailRow): Boolean = roleOf(row) == FolderRole.Junk

    private fun roleOf(row: MailRow): FolderRole? = roleOfFolder(row.folder)

    private fun roleOfFolder(folder: Long): FolderRole? =
        accounts.value.orEmpty().firstNotNullOfOrNull { all -> all.folders.find { it.id == folder } }?.role

    private fun leaveWith(notice: String? = null, action: suspend (Long) -> Unit) {
        val id = open.value?.row?.id ?: return
        attempt {
            action(id)
            // Another mail can be open by now.
            if (open.value?.row?.id == id) close()
            if (notice != null) say(notice)
        }
    }

    private fun load(row: MailRow) {
        opening?.cancel()
        opening = scope.launch {
            try {
                var mail = core.open(row.id)
                if (mail.picturesHidden && picturesAlwaysShown(row)) {
                    core.allowPictures(row.id)
                    mail = core.open(row.id)
                }
                change(row.id) { it.copy(mail = mail, error = null) }
            } catch (e: CoreException) {
                change(row.id) { it.copy(error = e.message) }
                return@launch
            }
            if (row.unread) {
                // Closing the mail before then cancels this, and it stays unread.
                if (settings.settings.value.markRead == MarkRead.AfterAMoment) delay(READ_PAUSE)
                attempt {
                    core.setRead(listOf(row.id), true)
                    change(row.id) { it.copy(row = it.row.copy(unread = false)) }
                }
            }
        }
    }

    /** A sender of junk must not learn that this address is read. */
    private fun picturesAlwaysShown(row: MailRow) = settings.settings.value.alwaysShowPictures && !isJunk(row)

    private fun change(id: Long, new: (Reading) -> Reading) {
        open.update { if (it?.row?.id == id) new(it) else it }
    }

    private fun attempt(action: suspend () -> Unit) {
        scope.launch {
            try {
                action()
            } catch (e: CoreException) {
                say(e.message)
            }
        }
    }
}
