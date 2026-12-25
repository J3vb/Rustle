// What the screens show and what a tap does. No Android in here, so it is tested on the PC.
package com.j3vb.rustle

import com.j3vb.rustle.core.Account
import com.j3vb.rustle.core.Answer
import com.j3vb.rustle.core.CoreException
import com.j3vb.rustle.core.Draft
import com.j3vb.rustle.core.Folder
import com.j3vb.rustle.core.FolderRole
import com.j3vb.rustle.core.MailCore
import com.j3vb.rustle.core.MailFilter
import com.j3vb.rustle.core.MailList
import com.j3vb.rustle.core.MailRow
import com.j3vb.rustle.core.OpenMail
import com.j3vb.rustle.core.Picture
import com.j3vb.rustle.core.SyncStatus
import com.j3vb.rustle.core.Tag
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
import kotlinx.coroutines.flow.flatMapLatest
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

private const val PAGE = 200
private const val READ_PAUSE = 2_000L

/** Which mail is asked for. No folder means every Inbox together. */
data class Asked(val folder: Long? = null, val filter: MailFilter = MailFilter.All, val limit: Int = PAGE)

/** A short message, with a button when [action] has a name. */
class Notice(val text: String, val action: String? = null, val onAction: () -> Unit = {})

/** What came back, with the question it answers. */
data class Shown(val asked: Asked, val list: MailList)

/** The mail on the reading screen. The top is there at once, [mail] a moment later. */
data class Reading(
    val row: MailRow,
    val mail: OpenMail? = null,
    val error: String? = null,
    /** The clean view: the page with only the text. Null for the original look. */
    val clean: OpenMail? = null,
)

@OptIn(ExperimentalCoroutinesApi::class)
class AppModel(
    private val core: MailCore,
    private val scope: CoroutineScope,
    file: SettingsFile = InMemory(),
    updater: Updater = NoUpdates,
    clock: () -> Long = System::currentTimeMillis,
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
    val list: StateFlow<Shown?> =
        asked.flatMapLatest { now ->
            core.mails(now.folder, now.filter, now.limit)
                .map { Shown(now, it) }
                .catch { if (it is CoreException) say(it.message) else throw it }
        }.stateIn(scope, SharingStarted.Eagerly, null)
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
        said.trySend(notice)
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
        // Undo can bring back a mail while the next one is being written.
        pen.value?.keepNow()
        pen.value = WriteModel(core, scope, draft, close = { pen.value = null }, say = ::say, reopen = ::show)
    }

    fun show(filter: MailFilter) {
        val now = asked.value
        if (filter != now.filter) asked.value = Asked(now.folder, filter)
    }

    fun goTo(folder: Long?) {
        if (folder != asked.value.folder) asked.value = Asked(folder)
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

    fun startSearch() {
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
        asked.value = shown.asked.copy(limit = shown.asked.limit + PAGE)
    }

    fun open(row: MailRow) {
        if (roleOf(row) == FolderRole.Drafts) return write { core.openDraft(row.id) }
        open.value = Reading(row)
        load(row)
    }

    fun close() {
        opening?.cancel()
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

    fun isJunk(row: MailRow): Boolean = roleOf(row) == FolderRole.Junk

    private fun roleOf(row: MailRow): FolderRole? =
        accounts.value.orEmpty().firstNotNullOfOrNull { all -> all.folders.find { it.id == row.folder } }?.role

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
