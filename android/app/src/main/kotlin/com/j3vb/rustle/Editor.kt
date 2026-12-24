// The text of a mail while it is written: which letters are bold, italic, underlined or a link, and the lists.
// The rules are those of the desktop (textarea.rs), so both apps write the same mail.
package com.j3vb.rustle

import com.j3vb.rustle.core.StyledPart
import kotlin.math.max
import kotlin.math.min

enum class Mark { Bold, Italic, Underline }

/** How one letter looks. */
data class Look(
    val bold: Boolean = false,
    val italic: Boolean = false,
    val underline: Boolean = false,
    val link: String? = null,
) {
    fun has(mark: Mark) = when (mark) {
        Mark.Bold -> bold
        Mark.Italic -> italic
        Mark.Underline -> underline
    }

    fun with(mark: Mark, on: Boolean) = when (mark) {
        Mark.Bold -> copy(bold = on)
        Mark.Italic -> copy(italic = on)
        Mark.Underline -> copy(underline = on)
    }
}

/**
 * [start] and [end] are the selection, or both the cursor.
 * [typing]: how the next letter looks, once a button says so.
 */
data class Editor(
    val text: String,
    val parts: List<StyledPart> = emptyList(),
    val start: Int = 0,
    val end: Int = start,
    val typing: Look? = null,
) {
    /** What the buttons show: the look of the next letter, or what the whole selection has. */
    val now: Look
        get() {
            if (start == end) return typing ?: typedAt(start)
            val looks = looks().subList(start, end)
            return Look(
                looks.all { it.bold },
                looks.all { it.italic },
                looks.all { it.underline },
                looks.first().link?.takeIf { link -> looks.all { it.link == link } },
            )
        }

    fun select(from: Int, to: Int): Editor {
        val (a, b) = min(from, to).coerceIn(0, text.length) to max(from, to).coerceIn(0, text.length)
        return if (a == start && b == end) this else copy(start = a, end = b, typing = null)
    }

    /** The keyboard made [new] of the text and put the cursor at [cursor]. */
    fun type(new: String, cursor: Int): Editor {
        if (new == text) return select(cursor, cursor)
        // The change stands before the cursor: that tells which of two equal letters is the new one.
        val behind = new.length - cursor.coerceIn(0, new.length)
        var same = 0
        while (same < min(behind, text.length) && text[text.length - 1 - same] == new[new.length - 1 - same]) same++
        val most = min(text.length, new.length)
        var from = 0
        while (from < most - same && text[from] == new[from]) from++
        while (same < most - from && text[text.length - 1 - same] == new[new.length - 1 - same]) same++
        val gone = text.length - same
        val put = new.substring(from, new.length - same)
        if (put == "\n" && gone == from) nextLine(from)?.let { return it }
        // Backspace right behind the dot of a list takes the whole dot.
        if (put.isEmpty() && gone == from + 1 && text.startsWith(DOT, from - 1) && lineStart(from) == from - 1) {
            return replace(from - 1, gone, "")
        }
        return replace(from, gone, put).select(cursor, cursor)
    }

    fun toggle(mark: Mark): Editor {
        val on = !now.has(mark)
        if (start == end) return copy(typing = now.with(mark, on))
        val looks = looks()
        for (at in start until end) looks[at] = looks[at].with(mark, on)
        return copy(parts = join(looks))
    }

    /** Put a dot before every line of the selection, or take it off when they all have one. */
    fun toggleList(): Editor {
        val first = lineStart(start)
        val lines = listOf(first) + (first until end).filter { text[it] == '\n' }.map { it + 1 }
        val all = lines.all { text.startsWith(DOT, it) }
        return lines.reversed().fold(this) { now, line ->
            val has = now.text.startsWith(DOT, line)
            when {
                all -> now.swap(line, line + DOT.length, "")
                has -> now
                else -> now.swap(line, line, DOT)
            }
        }
    }

    /** What the link button is about: the link at the cursor, else the selected words of one line. */
    fun linkPlace(): IntRange {
        val looks = looks()
        val here = now.link ?: looks.getOrNull(start)?.link ?: looks.getOrNull(start - 1)?.link.takeIf { start == end }
        if (here != null) {
            var (from, to) = start to end
            while (from > 0 && looks[from - 1].link == here) from--
            while (to < text.length && looks[to].link == here) to++
            return from until to
        }
        val from = if (lineStart(start) == start) start + listStart(line(start)) else start
        val to = text.indexOf('\n', from).takeIf { it in from until end } ?: end
        return from until max(from, to)
    }

    /** Make the words at [place] these [words], leading to [address]. Null takes the link off. */
    fun link(place: IntRange, words: String, address: String?): Editor {
        val (from, to) = place.first to place.last + 1
        val changed = if (text.substring(from, to) == words) this else replace(from, to, words)
        val looks = changed.looks()
        for (at in from until from + words.length) looks[at] = looks[at].copy(link = address)
        val cursor = from + words.length
        return changed.copy(parts = join(looks), start = cursor, end = cursor, typing = null)
    }

    /** Enter in a list: the next line is in the list too, and Enter on an empty line of it ends the list. */
    private fun nextLine(at: Int): Editor? {
        val from = lineStart(at)
        val line = line(at)
        val length = listStart(line)
        if (length == 0 || at < from + length) return null
        if (line.length == length) return replace(from, from + length, "")
        val number = line.takeWhile { it in '0'..'9' }.toIntOrNull()
        val next = if (number == null) line.take(length) else "${number + 1}${line.substring(length - 2, length)}"
        return replace(at, at, "\n$next")
    }

    /** The cursor ends up behind the new words. */
    private fun replace(from: Int, to: Int, words: String): Editor {
        val looks = looks()
        val look = if (from == to) typing ?: typedAt(from) else looks[from].copy(link = oneLink(looks, from, to))
        val left = looks.subList(0, from) + List(words.length) { look } + looks.subList(to, looks.size)
        val cursor = from + words.length
        return Editor(text.replaceRange(from, to, words), join(left), cursor)
    }

    /** Like [replace], with plain words, and the selection stays on the same letters. */
    private fun swap(from: Int, to: Int, words: String): Editor {
        val looks = looks()
        val left = looks.subList(0, from) + List(words.length) { Look() } + looks.subList(to, looks.size)
        fun moved(at: Int) = if (at >= to) at + words.length - (to - from) else min(at, from)
        return Editor(text.replaceRange(from, to, words), join(left), moved(start), moved(end))
    }

    private fun oneLink(looks: List<Look>, from: Int, to: Int) =
        looks[from].link?.takeIf { link -> (from until to).all { looks[it].link == link } }

    /** Like the letter before it; at the start of a line like the letter after it. Behind a link comes no more link. */
    private fun typedAt(at: Int): Look {
        val looks = looks()
        val before = looks.getOrNull(at - 1)
        val after = looks.getOrNull(at)
        val atStart = at == 0 || text[at - 1] == '\n'
        val like = if (atStart && after != null && text[at] != '\n') after else before
        return (like ?: Look()).copy(link = before?.link?.takeIf { it == after?.link })
    }

    private fun lineStart(at: Int) = if (at == 0) 0 else text.lastIndexOf('\n', at - 1) + 1

    private fun line(at: Int) = text.substring(lineStart(at)).substringBefore('\n')

    private fun looks(): MutableList<Look> {
        val all = MutableList(text.length) { Look() }
        for (part in parts) {
            val look = Look(part.bold, part.italic, part.underline, part.link)
            for (at in part.start until min(part.end, text.length)) all[at] = look
        }
        return all
    }
}

/** What the list button puts before a line. */
const val DOT = "• "

/** How long the start of a list line is ("• ", "- ", "12. "), or 0. */
private fun listStart(line: String): Int {
    if (line.startsWith(DOT) || line.startsWith("- ") || line.startsWith("* ")) return 2
    val digits = line.takeWhile { it in '0'..'9' }.length
    val number = digits in 1..3 && (line.startsWith(". ", digits) || line.startsWith(") ", digits))
    return if (number) digits + 2 else 0
}

private fun join(looks: List<Look>): List<StyledPart> {
    val parts = mutableListOf<StyledPart>()
    var from = 0
    for (at in 1..looks.size) {
        if (at < looks.size && looks[at] == looks[from]) continue
        val look = looks[from]
        if (look != Look()) parts += StyledPart(from, at, look.bold, look.italic, look.underline, look.link)
        from = at
    }
    return parts
}

/** The whole address of a link as it was typed ("example.com/a", "anna@example.com"), or null when it is none. */
fun linkAddress(typed: String): String? {
    val text = typed.trim()
    if (text.isEmpty() || text.any { it.isWhitespace() || it.isISOControl() }) return null
    val scheme = listOf("https://", "http://", "mailto:").find { text.startsWith(it, ignoreCase = true) }
    if (scheme != null) return text.takeIf { it.length > scheme.length }
    if (isAddress(text)) return "mailto:$text"
    val host = text.substringBefore('/').substringBefore('?').substringBefore('#')
    val port = host.substringAfter(':', "0")
    val good = '.' in host.substringBefore(':').trim('.') && port.isNotEmpty() && port.all { it in '0'..'9' }
    return if (good && '@' !in host) "https://$text" else null
}
