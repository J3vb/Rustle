// Doing something with mail from the list: swiping one away, or several picked ones at once.
// Mail that leaves the list waits a few seconds, so that Undo can keep it.
package com.j3vb.rustle

import com.j3vb.rustle.core.CoreException
import com.j3vb.rustle.core.Folder
import com.j3vb.rustle.core.FolderRole
import com.j3vb.rustle.core.MailCore
import com.j3vb.rustle.core.MailRow
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/** How long Undo stays. */
internal const val UNDO_WAIT = 5_000L

/** The longest the store takes to show a move. */
private const val SETTLE = 3_000L

class Triage(
    private val core: MailCore,
    private val scope: CoroutineScope,
    private val role: (folder: Long) -> FolderRole?,
    private val say: (String) -> Unit,
) {
    private class Waiting(val hidden: Map<Long, Long>, val action: suspend (List<Long>) -> Unit)

    private var waiting: Waiting? = null
    private var timer: Job? = null

    private val ticked = MutableStateFlow(emptySet<Long>())
    private val away = MutableStateFlow(emptyMap<Long, Long>())
    private val undoText = MutableStateFlow<String?>(null)

    /** The mails that are picked. */
    val picked: StateFlow<Set<Long>> = ticked.asStateFlow()

    /** Mail that is on its way out: its id, and the folder it leaves. */
    val gone: StateFlow<Map<Long, Long>> = away.asStateFlow()

    /** What Undo would take back, or null. */
    val undoable: StateFlow<String?> = undoText.asStateFlow()

    fun pick(row: MailRow) = ticked.update { if (row.id in it) it - row.id else it + row.id }

    fun pickAll(rows: List<MailRow>) {
        ticked.value = rows.map { it.id }.toSet()
    }

    fun unpick() {
        ticked.value = emptySet()
    }

    fun canArchive(row: MailRow): Boolean = role(row.folder).let { it != FolderRole.Archive && it != FolderRole.Drafts }

    fun archive(rows: List<MailRow>) = leave(rows.filter(::canArchive), "Archived") { core.archive(it) }

    fun delete(rows: List<MailRow>) = leave(rows, "Deleted") { core.delete(it) }

    fun move(rows: List<MailRow>, folder: Folder) =
        leave(rows, "Moved to ${folder.name}") { core.move(it, folder.id) }

    fun junk(rows: List<MailRow>, on: Boolean) =
        leave(rows, if (on) "Moved to Junk" else "Moved to the Inbox") { core.setJunk(it, on) }

    /** [back] is the time in words. */
    fun snooze(rows: List<MailRow>, until: Long, back: String) =
        leave(rows, "Back on $back") { core.snooze(it, until) }

    /** Read when one of them is unread, or else unread. */
    fun read(rows: List<MailRow>) {
        val read = rows.any { it.unread }
        now(rows) { core.setRead(it, read) }
    }

    /** Flag when one of them has none, or else take the flags off. */
    fun flag(rows: List<MailRow>) {
        val on = rows.any { !it.flagged }
        now(rows) { core.setFlagged(it, on) }
    }

    fun undo() {
        val last = waiting ?: return
        waiting = null
        timer?.cancel()
        undoText.value = null
        away.update { it - last.hidden.keys }
    }

    /** Do what is waiting, now. */
    fun commit() {
        val last = waiting ?: return
        waiting = null
        timer?.cancel()
        undoText.value = null
        scope.launch {
            try {
                last.action(last.hidden.keys.toList())
                delay(SETTLE)
            } catch (e: CoreException) {
                say(e.message)
            } finally {
                away.update { it - last.hidden.keys }
            }
        }
    }

    private fun leave(rows: List<MailRow>, words: String, action: suspend (List<Long>) -> Unit) {
        unpick()
        if (rows.isEmpty()) return
        commit()
        val hidden = rows.associate { it.id to it.folder }
        away.update { it + hidden }
        waiting = Waiting(hidden, action)
        undoText.value = if (rows.size == 1) words else "$words: ${rows.size} mails"
        timer = scope.launch {
            delay(UNDO_WAIT)
            commit()
        }
    }

    private fun now(rows: List<MailRow>, action: suspend (List<Long>) -> Unit) {
        unpick()
        scope.launch {
            try {
                action(rows.map { it.id })
            } catch (e: CoreException) {
                say(e.message)
            }
        }
    }
}
