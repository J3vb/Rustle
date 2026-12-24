package com.j3vb.rustle

import com.j3vb.rustle.core.StyledPart
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class EditorTest {
    /** Type [words] at the cursor, letter by letter, as a keyboard does. */
    private fun Editor.add(words: String) = words.fold(this) { now, letter ->
        now.type(now.text.replaceRange(now.start, now.end, letter.toString()), now.start + 1)
    }

    private fun Editor.backspace() = type(text.removeRange(start - 1, start), start - 1)

    private fun bold(start: Int, end: Int) = StyledPart(start, end, bold = true)

    private fun link(start: Int, end: Int, to: String) = StyledPart(start, end, link = to)

    private val web = "https://example.com/route"

    @Test
    fun theButtonCountsForWhatIsTypedNext() {
        val on = Editor("").add("Please ").toggle(Mark.Bold)
        assertTrue(on.now.bold)
        val off = on.add("be on time").toggle(Mark.Bold).add(", ok?")
        assertEquals("Please be on time, ok?", off.text)
        assertEquals(listOf(bold(7, 17)), off.parts)
    }

    @Test
    fun aSelectionGetsTheMarkAndLosesItAgain() {
        val some = Editor("one two three").select(4, 7).toggle(Mark.Bold)
        assertEquals(listOf(bold(4, 7)), some.parts)
        val all = some.select(0, 13).toggle(Mark.Bold)
        assertEquals("first all of it", listOf(bold(0, 13)), all.parts)
        assertEquals(emptyList<StyledPart>(), all.toggle(Mark.Bold).parts)
        val both = some.select(6, 9).toggle(Mark.Italic).parts
        val middle = StyledPart(6, 7, bold = true, italic = true)
        assertEquals(listOf(bold(4, 6), middle, StyledPart(7, 9, italic = true)), both)
    }

    @Test
    fun marksMoveAlongWithTheText() {
        val text = Editor("one two three", listOf(bold(4, 7)))
        assertEquals(listOf(bold(6, 9)), text.select(0, 0).add("a ").parts)
        assertEquals("behind bold it stays bold", listOf(bold(4, 8)), text.select(7, 7).add("s").parts)
        assertEquals(listOf(bold(4, 6)), text.select(7, 7).backspace().parts)
        // The keyboard puts a whole word right at once.
        val fixed = text.select(7, 7).type("one second three", 10)
        assertEquals(listOf(bold(4, 10)), fixed.parts)
    }

    @Test
    fun theCursorTellsWhichOfTwoEqualLettersIsNew() {
        val text = Editor("aa", listOf(bold(1, 2)))
        assertEquals("in front of both", listOf(bold(2, 3)), text.select(0, 0).add("a").parts)
        assertEquals("behind both", listOf(bold(1, 3)), text.select(2, 2).add("a").parts)
    }

    @Test
    fun enterGoesOnWithTheListAndEndsIt() {
        val list = Editor("").toggleList().add("milk\nbread\n")
        assertEquals("• milk\n• bread\n• ", list.text)
        val ended = list.add("\n")
        assertEquals("• milk\n• bread\n", ended.text)
        assertEquals("Bye", ended.add("Bye").text.substringAfterLast('\n'))
        assertEquals("9. nine\n10. ", Editor("").add("9. nine\n").text)
        assertEquals("in front of the list Enter is only Enter", "\n• a", Editor("• a").add("\n").text)
    }

    @Test
    fun theListButtonTakesEveryLineOfTheSelection() {
        val text = Editor("a\n• b\nc", listOf(bold(6, 7))).select(0, 7)
        val list = text.toggleList()
        assertEquals("• a\n• b\n• c", list.text)
        assertEquals("still bold: c", listOf(bold(10, 11)), list.parts)
        assertEquals("a\nb\nc", list.toggleList().text)
        assertEquals("the cursor stays behind its letter", 4, Editor("ab").select(2, 2).toggleList().start)
    }

    @Test
    fun backspaceBehindTheDotTakesTheDot() {
        val text = Editor("• a\n• ").select(6, 6).backspace()
        assertEquals("• a\n", text.text)
        assertEquals("• a", Editor("• ab").select(4, 4).backspace().text)
    }

    @Test
    fun aLinkIsPutInAndTypingBehindItIsNoLink() {
        val start = Editor("See ").select(4, 4)
        val text = start.link(start.linkPlace(), "the route", web).add(" now")
        assertEquals("See the route now", text.text)
        assertEquals(listOf(link(4, 13, web)), text.parts)
        assertEquals("inside it is", listOf(link(4, 14, web)), text.select(6, 6).add("n").parts)
    }

    @Test
    fun aLinkCanBeChangedAndTakenOff() {
        val text = Editor("See the route now", listOf(link(4, 13, web))).select(6, 6)
        assertEquals(4..12, text.linkPlace())
        assertEquals("right behind it too", 4..12, text.select(13, 13).linkPlace())
        val other = text.link(text.linkPlace(), "this", "https://example.org")
        assertEquals("See this now", other.text)
        assertEquals(listOf(link(4, 8, "https://example.org")), other.parts)
        assertEquals(emptyList<StyledPart>(), text.link(text.linkPlace(), "the route", null).parts)
    }

    @Test
    fun selectedWordsBecomeTheLinkAndKeepTheirMarks() {
        val text = Editor("• a b\nc", listOf(bold(4, 5))).select(0, 7)
        assertEquals("one line, without its dot", 2..4, text.linkPlace())
        val linked = text.link(2..4, "a b", web)
        assertEquals(listOf(link(2, 4, web), StyledPart(4, 5, bold = true, link = web)), linked.parts)
    }

    @Test
    fun onlyWebAndMailAddressesCanBeALink() {
        assertEquals("https://example.com/route?a=b:c", linkAddress(" example.com/route?a=b:c "))
        assertEquals("https://example.com:8080", linkAddress("example.com:8080"))
        assertEquals("http://example.com", linkAddress("http://example.com"))
        assertEquals("mailto:anna@example.com", linkAddress("anna@example.com"))
        for (bad in listOf("", "route", "the route.com", "javascript:alert(1).x", "file:///a.b", "https://")) {
            assertNull(bad, linkAddress(bad))
        }
    }
}
