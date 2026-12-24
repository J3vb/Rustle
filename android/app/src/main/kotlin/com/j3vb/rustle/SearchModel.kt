// Searching: what is typed, where it looks, and what it finds. The words mean the same as on the desktop.
package com.j3vb.rustle

import com.j3vb.rustle.core.CoreException
import com.j3vb.rustle.core.MailCore
import com.j3vb.rustle.core.MailList
import com.j3vb.rustle.core.Where
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.emitAll
import kotlinx.coroutines.flow.flatMapLatest
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/** [round] goes up when Rustle changes the text itself, so the box knows to take it over. */
data class SearchText(val text: String = "", val round: Int = 0)

data class Question(val words: String, val where: Where, val limit: Int)

data class Found(val question: Question, val list: MailList)

/** [folder] is the one that was open: null for every Inbox. */
@OptIn(ExperimentalCoroutinesApi::class)
class SearchModel(
    private val core: MailCore,
    private val scope: CoroutineScope,
    val folder: Long?,
    private val say: (String) -> Unit,
) {
    private data class Asked(
        val typed: SearchText = SearchText(),
        val where: Where = Where.Everywhere,
        val limit: Int = PAGE,
    )

    private val asked = MutableStateFlow(Asked())

    val typed: StateFlow<SearchText> = asked.map { it.typed }.stateIn(scope, SharingStarted.Eagerly, SearchText())
    val where: StateFlow<Where> = asked.map { it.where }.stateIn(scope, SharingStarted.Eagerly, Where.Everywhere)
    val recent: StateFlow<List<String>> = core.recentSearches.stateIn(scope, SharingStarted.Eagerly, emptyList())

    /** Null while there is nothing to search for, or no answer yet. */
    val found: StateFlow<Found?> = asked
        .map { now -> question(now.typed.text)?.let { Question(it, now.where, now.limit) } }
        .distinctUntilChanged()
        .flatMapLatest { question ->
            flow {
                if (question == null) return@flow emit(null)
                delay(TYPING_PAUSE)
                val answers = core.search(question.words, question.where, question.limit)
                emitAll(answers.map { Found(question, it) })
            }.catch { if (it is CoreException) say(it.message) else throw it }
        }
        .stateIn(scope, SharingStarted.Eagerly, null)

    fun type(text: String) = asked.update { it.copy(typed = it.typed.copy(text = text), limit = PAGE) }

    fun look(where: Where) = asked.update { it.copy(where = where, limit = PAGE) }

    /** Put a filter behind what is there, like `from:` or `is:unread `. */
    fun add(filter: String) = replace {
        if (it.isEmpty() || it.endsWith(' ')) it + filter else "$it $filter"
    }

    /** Put a whole word in, or take it out when it is there. */
    fun toggle(word: String) {
        val words = asked.value.typed.text.split(' ').filter { it.isNotEmpty() }
        if (word in words) replace { (words - word).joinToString(" ", postfix = " ").trimStart() } else add("$word ")
    }

    fun run(words: String) {
        replace { words }
        keep()
    }

    fun clear() = replace { "" }

    /** This search was really used: it goes in the list of recent ones. */
    fun keep() {
        val words = question(asked.value.typed.text) ?: return
        attempt { core.keepSearch(words) }
    }

    fun forget(words: String) = attempt { core.forgetSearch(words) }

    fun loadMore() {
        val shown = found.value ?: return
        if (!shown.list.hasMore || shown.question.limit != asked.value.limit) return
        asked.update { it.copy(limit = it.limit + PAGE) }
    }

    private fun replace(new: (String) -> String) = asked.update {
        it.copy(typed = SearchText(new(it.typed.text), it.typed.round + 1), limit = PAGE)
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

    companion object {
        private const val PAGE = 200
        private const val TYPING_PAUSE = 250L
        private val WAITING = setOf("from:", "to:", "subject:")

        /** What there is to search for. A filter that still waits for its name does not count. */
        fun question(text: String): String? =
            text.split(' ').filter { it.isNotEmpty() && it.lowercase() !in WAITING }.joinToString(" ").ifEmpty { null }
    }
}
