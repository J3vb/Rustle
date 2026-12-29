// Writing a mail: what is typed, keeping it as a draft, and sending it.
package com.j3vb.rustle

import com.j3vb.rustle.core.CoreException
import com.j3vb.rustle.core.Draft
import com.j3vb.rustle.core.DraftFile
import com.j3vb.rustle.core.MailCore
import com.j3vb.rustle.core.Person
import com.j3vb.rustle.core.StyledPart
import java.io.File
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

enum class Line { To, Cc, Bcc }

data class Writing(
    val draft: Draft,
    /** What stands in a line of people and is not an address yet. */
    val typing: Map<Line, String> = emptyMap(),
    val suggestions: List<Person> = emptyList(),
    /** The sender, receivers and subject each have a line of their own on the screen. */
    val allFields: Boolean = false,
    val copies: Boolean = false,
    /** Null while nothing had to be kept yet. */
    val saved: Boolean? = null,
    /** It is being kept or sent, so it can not change now. */
    val busy: Boolean = false,
    val error: String? = null,
    /** The sheet for a link is open. */
    val linking: Boolean = false,
    /** The sheet that asks whether a file was forgotten is open. */
    val forgotFile: Boolean = false,
)

class WriteModel(
    private val core: MailCore,
    private val scope: CoroutineScope,
    start: Draft,
    private val close: () -> Unit,
    private val say: (Notice) -> Unit,
    /** Open a mail that was taken back. */
    private val reopen: (Draft) -> Unit,
    private val undoSend: () -> UndoSend = { UndoSend.Ten },
) {
    private val first = start
    private val now = MutableStateFlow(
        Writing(start, allFields = start.to.isEmpty(), copies = start.cc.isNotEmpty() || start.bcc.isNotEmpty()),
    )
    private val oneAtATime = Mutex()
    private var saving: Job? = null
    private var looking: Job? = null

    val writing: StateFlow<Writing> = now.asStateFlow()

    fun showFields(all: Boolean) = now.update { it.copy(allFields = all) }

    fun showCopies() = now.update { it.copy(copies = true) }

    fun from(account: Long) = edit { it.copy(account = account) }

    fun subject(text: String) = edit { it.copy(subject = text) }

    fun text(text: String, styled: List<StyledPart> = emptyList()) = edit { it.copy(text = text, styled = styled) }

    fun link() = now.update { it.copy(linking = !it.busy) }

    fun closeSheet() = now.update { it.copy(linking = false, forgotFile = false) }

    /** A comma, space or Enter behind an address makes it a person. A name can have spaces in it. */
    fun type(line: Line, text: String) {
        val done = text.lastOrNull()?.let { it in " ,;\n" } == true && isAddress(text.dropLast(1))
        if (done) return add(line, Person(null, text.dropLast(1).trim()))
        now.update { it.copy(typing = it.typing + (line to text), suggestions = emptyList(), error = null) }
        looking?.cancel()
        if (text.trim().length < 2) return
        looking = scope.launch {
            delay(TYPING_PAUSE)
            val people = try {
                core.people(text.trim())
            } catch (_: CoreException) {
                emptyList()
            }
            now.update { it.copy(suggestions = people.filter { person -> person !in it.draft.people(line) }) }
        }
    }

    fun add(line: Line, person: Person) {
        looking?.cancel()
        now.update { it.copy(typing = it.typing - line, suggestions = emptyList()) }
        edit { draft ->
            val people = draft.people(line)
            val there = people.any { it.address.equals(person.address, ignoreCase = true) }
            if (there) draft else draft.with(line, people + person)
        }
    }

    fun remove(line: Line, person: Person) = edit { it.with(line, it.people(line) - person) }

    /** The line lost the cursor: a whole address that stands there counts. */
    fun leave(line: Line) {
        val text = now.value.typing[line].orEmpty().trim()
        if (isAddress(text)) add(line, Person(null, text))
    }

    fun attach(files: List<DraftFile>) {
        if ((now.value.draft.files + files).sumOf { it.size } > MOST_BYTES) {
            files.forEach(::drop)
            return say(Notice(TOO_BIG))
        }
        edit { it.copy(files = it.files + files) }
    }

    fun detach(file: DraftFile) {
        edit { it.copy(files = it.files - file) }
        drop(file)
    }

    /** Close the sheet, or else the screen. What was typed is kept. */
    fun back() {
        if (now.value.busy) return
        if (now.value.linking || now.value.forgotFile) return closeSheet()
        saving?.cancel()
        looking?.cancel()
        Line.entries.forEach(::leave)
        saving?.cancel()
        if (now.value.draft.sameAs(first) && typing().isEmpty()) return close()
        now.update { it.copy(busy = true, error = null) }
        scope.launch {
            // When it can not be kept, the screen stays open with everything on it.
            if (save()) {
                now.value.draft.files.forEach(::drop)
                close()
                say(Notice("Kept in Drafts."))
            } else {
                now.update { it.copy(busy = false) }
            }
        }
    }

    private fun typing() = now.value.typing.values.filter { it.isNotBlank() }

    /** The app goes to the background, and the phone may end it there. */
    fun keepNow() {
        if (now.value.saved == false && !now.value.busy) scope.launch { save() }
    }

    /** Asks first, unless there is nothing to lose. */
    fun throwAway() {
        if (now.value.busy) return
        val draft = now.value.draft
        if (draft.id == null && draft.sameAs(first)) return close()
        say(Notice("Throw this mail away?", "Throw away", onAction = ::reallyThrowAway))
    }

    private fun reallyThrowAway() {
        if (now.value.busy) return
        saving?.cancel()
        now.update { it.copy(busy = true, error = null) }
        scope.launch {
            try {
                oneAtATime.withLock { now.value.draft.id?.let { core.deleteDraft(it) } }
                now.value.draft.files.forEach(::drop)
                close()
            } catch (e: CoreException) {
                now.update { it.copy(busy = false, error = e.message) }
            }
        }
    }

    /** [sure]: the user saw that no file is attached. */
    fun send(sure: Boolean = false) {
        if (now.value.busy) return
        closeSheet()
        Line.entries.forEach(::leave)
        val writing = now.value
        val half = typing().firstOrNull()
        val problem = when {
            half != null -> "\"${half.trim()}\" is not a mail address."
            writing.draft.run { to.isEmpty() && cc.isEmpty() && bcc.isEmpty() } -> "Who is it for?"
            else -> null
        }
        if (problem != null) return now.update { it.copy(error = problem, allFields = true) }
        saving?.cancel()
        now.update { it.copy(busy = true, error = null) }
        scope.launch {
            try {
                if (!sure && core.forgetsFile(now.value.draft)) {
                    return@launch now.update { it.copy(busy = false, forgotFile = true) }
                }
                val wait = undoSend().seconds
                val sent = oneAtATime.withLock { core.send(now.value.draft, wait) }
                now.value.draft.files.forEach(::drop)
                close()
                val notice = if (wait == 0) {
                    Notice("Sending…")
                } else {
                    Notice("Sending in a moment…", "Undo", stays = wait * 1000L) { takeBack(sent) }
                }
                say(notice)
            } catch (e: CoreException) {
                now.update { it.copy(busy = false, error = e.message) }
            }
        }
    }

    private fun takeBack(sent: Long) {
        scope.launch {
            try {
                val draft = core.takeBack(sent)
                if (draft != null) reopen(draft) else say(Notice("Too late: it was sent already."))
            } catch (e: CoreException) {
                say(Notice(e.message))
            }
        }
    }

    private fun edit(new: (Draft) -> Draft) {
        val old = now.value
        if (old.busy) return
        val draft = new(old.draft)
        if (draft == old.draft) return
        now.update { it.copy(draft = draft, saved = false, error = null) }
        saving?.cancel()
        saving = scope.launch {
            delay(SAVE_PAUSE)
            save()
        }
    }

    private suspend fun save(): Boolean = oneAtATime.withLock {
        val draft = now.value.draft
        try {
            val id = core.saveDraft(draft)
            // More can be typed by now: that is not kept yet.
            now.update { it.copy(draft = it.draft.copy(id = id), saved = it.draft.sameAs(draft)) }
            true
        } catch (e: CoreException) {
            say(Notice(e.message))
            false
        }
    }

    /** The core has the files now; a readable copy must not stay behind. */
    private fun drop(file: DraftFile) {
        file.path?.let { File(it).delete() }
    }

    companion object {
        /** All files of one mail together, the same as on the desktop. */
        const val MOST_BYTES = 18L * 1024 * 1024
        const val TOO_BIG = "The files of one mail can be 18 MB together."
        private const val TYPING_PAUSE = 200L
        private const val SAVE_PAUSE = 2_000L
    }
}

private fun Draft.sameAs(other: Draft) = copy(id = null) == other.copy(id = null)

fun Draft.people(line: Line): List<Person> = when (line) {
    Line.To -> to
    Line.Cc -> cc
    Line.Bcc -> bcc
}

private fun Draft.with(line: Line, people: List<Person>) = when (line) {
    Line.To -> copy(to = people)
    Line.Cc -> copy(cc = people)
    Line.Bcc -> copy(bcc = people)
}
