package com.j3vb.rustle

import com.j3vb.rustle.core.Answer
import com.j3vb.rustle.core.CoreException
import com.j3vb.rustle.core.Draft
import com.j3vb.rustle.core.DraftFile
import com.j3vb.rustle.core.FolderRole
import com.j3vb.rustle.core.MailCore
import com.j3vb.rustle.core.Person
import com.j3vb.rustle.core.StyledPart
import com.j3vb.rustle.sample.SampleCore
import java.io.File
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withContext
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class WriteModelTest {
    private val kept = mutableListOf<Draft>()
    private val sent = mutableListOf<Draft>()
    private val deleted = mutableListOf<Long>()
    private val waits = mutableListOf<Int>()
    private var broken = false
    private val sample = SampleCore(1_797_000_000)
    private val core = object : MailCore by sample {
        override suspend fun saveDraft(draft: Draft): Long {
            if (broken) throw CoreException("The disk is full.")
            kept += draft
            return sample.saveDraft(draft)
        }

        override suspend fun send(draft: Draft, undoSeconds: Int): Long {
            if (broken) throw CoreException("The disk is full.")
            sent += draft
            waits += undoSeconds
            return sample.send(draft, undoSeconds)
        }

        override suspend fun deleteDraft(id: Long) {
            deleted += id
            sample.deleteDraft(id)
        }

        override suspend fun changeFrom(draft: Draft, account: Long) =
            draft.copy(account = account, text = "-- \nthe other one")

        override suspend fun throwAwayOriginal(draft: Draft) {
            originals += draft
        }
    }
    private val originals = mutableListOf<Draft>()
    private val sofie = Person("Sofie Maes", "sofie@example.com")

    private fun test(body: suspend TestScope.(AppModel) -> Unit) = runTest(UnconfinedTestDispatcher()) {
        body(AppModel(core, backgroundScope))
    }

    private val AppModel.pen: WriteModel get() = writing.value!!
    private val WriteModel.now: Writing get() = writing.value

    private suspend fun AppModel.open(subject: String) {
        val rows = list.first { it != null }!!.list.rows
        open(rows.first { it.subject == subject })
    }

    private suspend fun AppModel.showDrafts(): List<String> {
        val drafts = accounts.first { it != null }!!.first().folders.first { it.role == FolderRole.Drafts }
        goTo(drafts.id)
        return list.first { it?.asked?.folder == drafts.id }!!.list.rows.map { it.subject }
    }

    @Test
    fun theChosenWaitGoesToTheCoreAndOnTheNotice() = test { model ->
        model.write()
        model.pen.add(Line.To, sofie)
        model.pen.send()
        val usual = model.notices.first()
        assertEquals("Undo", usual.action)
        assertEquals(10_000L, usual.stays)
        model.settings.undoSend(UndoSend.Off)
        model.write()
        model.pen.add(Line.To, sofie)
        model.pen.send()
        val none = model.notices.first()
        assertEquals("Sending…", none.text)
        assertNull(none.action)
        assertEquals(listOf(10, 0), waits)
    }

    @Test
    fun aNewMailStartsWithEveryFieldAndAReplyWithTheText() = test { model ->
        model.write()
        assertTrue(model.pen.now.allFields)
        model.pen.back()
        assertNull("nothing typed, so nothing to keep", model.writing.value)
        assertEquals(emptyList<Draft>(), kept)
        model.open("Saturday plans")
        model.answer(Answer.Reply)
        assertFalse(model.pen.now.allFields)
        assertEquals("Re: Saturday plans", model.pen.now.draft.subject)
        assertEquals("Lotte Janssens", model.pen.now.draft.to.single().name)
        assertEquals("Lotte Janssens", model.pen.now.draft.quote!!.from)
    }

    @Test
    fun forwardingTakesTheFilesAlong() = test { model ->
        model.open("Re: printer files")
        model.answer(Answer.Forward)
        assertEquals("Fwd: printer files", model.pen.now.draft.subject)
        assertEquals(emptyList<Person>(), model.pen.now.draft.to)
        assertEquals(2, model.pen.now.draft.files.size)
    }

    @Test
    fun anAddressBecomesAPersonAfterAComma() = test { model ->
        model.write()
        model.pen.type(Line.To, "marc@example.com,")
        assertEquals(listOf(Person(null, "marc@example.com")), model.pen.now.draft.to)
        assertNull(model.pen.now.typing[Line.To])
        model.pen.type(Line.To, "Lotte ")
        assertEquals("a name can go on after a space", "Lotte ", model.pen.now.typing[Line.To])
        model.pen.add(Line.To, Person("Marc", "MARC@example.com"))
        assertEquals("nobody gets it twice", 1, model.pen.now.draft.to.size)
    }

    @Test
    fun typingANameShowsWhoItCanBe() = test { model ->
        model.write()
        model.pen.type(Line.To, "lo")
        advanceTimeBy(300)
        val lotte = model.pen.now.suggestions.single()
        model.pen.add(Line.To, lotte)
        assertEquals(emptyList<Person>(), model.pen.now.suggestions)
        assertEquals(listOf(lotte), model.pen.now.draft.to)
    }

    @Test
    fun itIsKeptAfterAPauseAndOnlyOnce() = test { model ->
        model.write()
        model.pen.text("Hel")
        advanceTimeBy(1_000)
        model.pen.text("Hello")
        assertEquals(false, model.pen.now.saved)
        advanceTimeBy(2_100)
        assertEquals(listOf("Hello"), kept.map { it.text })
        assertEquals(true, model.pen.now.saved)
        model.pen.text("Hello you")
        advanceTimeBy(2_100)
        assertNotNull("the same draft again, not a second one", kept.last().id)
    }

    @Test
    fun goingBackKeepsADraftThatOpensAgain() = test { model ->
        model.write()
        model.pen.subject("Old bike")
        model.pen.type(Line.To, "marc@example.com")
        model.pen.back()
        assertNull(model.writing.value)
        assertEquals("Kept in Drafts.", model.notices.first().text)
        assertEquals("marc@example.com", kept.single().to.single().address)
        assertTrue("Old bike" in model.showDrafts())
        model.open("Old bike")
        assertEquals("Old bike", model.pen.now.draft.subject)
        assertNull("a draft is written on, not read", model.reading.value)
    }

    @Test
    fun whatCanNotBeKeptStaysOnTheScreen() = test { model ->
        model.write()
        model.pen.text("A long story")
        broken = true
        model.pen.back()
        assertEquals("A long story", model.pen.now.draft.text)
        assertEquals("The disk is full.", model.notices.first().text)
        model.pen.add(Line.To, sofie)
        model.pen.send()
        assertEquals("The disk is full.", model.pen.now.error)
        broken = false
        model.pen.send()
        assertEquals("A long story", sent.single().text)
        assertNull(model.writing.value)
    }

    @Test
    fun aMailWithoutAReceiverOrWithHalfAnAddressIsNotSent() = test { model ->
        model.write()
        model.pen.send()
        assertEquals("Who is it for?", model.pen.now.error)
        model.pen.add(Line.To, sofie)
        model.pen.type(Line.Cc, "marc@exa")
        model.pen.send()
        assertEquals("\"marc@exa\" is not a mail address.", model.pen.now.error)
        assertEquals(emptyList<Draft>(), sent)
        model.pen.type(Line.Cc, "marc@example.com")
        model.pen.send()
        assertEquals("marc@example.com", sent.single().cc.single().address)
    }

    @Test
    fun undoBringsTheMailBack() = test { model ->
        model.write()
        model.pen.add(Line.To, sofie)
        model.pen.text("Too fast")
        model.pen.send()
        val notice = model.notices.first()
        assertEquals("Undo", notice.action)
        notice.onAction()
        assertEquals("Too fast", model.pen.now.draft.text)
        notice.onAction()
        assertEquals("Too late: it was sent already.", model.notices.first().text)
    }

    @Test
    fun aForgottenFileIsAskedForOnce() = test { model ->
        model.write()
        model.pen.add(Line.To, sofie)
        model.pen.text("See the attachment.")
        model.pen.send()
        assertTrue(model.pen.now.forgotFile)
        assertFalse(model.pen.now.busy)
        assertEquals(emptyList<Draft>(), sent)
        model.pen.back()
        assertFalse("back closes the question, not the mail", model.pen.now.forgotFile)
        model.pen.send()
        model.pen.send(sure = true)
        assertEquals("See the attachment.", sent.single().text)
        assertNull(model.writing.value)
    }

    @Test
    fun boldAndLinksAreKeptWithTheText() = test { model ->
        val parts = listOf(StyledPart(0, 4, bold = true), StyledPart(9, 14, link = "https://example.com"))
        model.write()
        model.pen.add(Line.To, sofie)
        model.pen.text("Here the route", parts)
        advanceTimeBy(2_100)
        assertEquals(parts, kept.last().styled)
        model.pen.text("Here the route")
        assertEquals("only the look changed", false, model.pen.now.saved)
        model.pen.link()
        model.pen.back()
        assertFalse(model.pen.now.linking)
        model.pen.text("Here the route", parts)
        model.pen.send()
        assertEquals(parts, sent.single().styled)
    }

    /** Without it the core cannot put the answer under the mail it answers. */
    @Test
    fun whatTheMailAnswersComesBackToTheCore() = test { model ->
        model.open("Saturday plans")
        model.answer(Answer.Reply)
        val origin = model.pen.now.draft.origin
        assertNotNull(origin)
        model.pen.text("Yes")
        advanceTimeBy(2_100)
        model.pen.send()
        assertEquals(origin, kept.first().origin)
        assertEquals(origin, sent.single().origin)
        model.notices.first().onAction()
        assertEquals(origin, model.pen.now.draft.origin)
    }

    @Test
    fun undoDoesNotLoseTheNextMail() = test { model ->
        model.write()
        model.pen.add(Line.To, sofie)
        model.pen.send()
        val notice = model.notices.first()
        model.write()
        model.pen.text("The next one")
        notice.onAction()
        assertEquals(listOf(sofie), model.pen.now.draft.to)
        assertEquals("The next one", kept.last().text)
    }

    @Test
    fun throwingAwayAsksFirst() = test { model ->
        model.write()
        model.pen.throwAway()
        assertNull("an empty mail just goes", model.writing.value)
        model.write()
        model.pen.text("Never mind")
        advanceTimeBy(2_100)
        model.pen.throwAway()
        assertNotNull(model.writing.value)
        val notice = model.notices.first()
        assertEquals("Throw this mail away?", notice.text)
        notice.onAction()
        assertNull(model.writing.value)
        assertEquals(1, deleted.size)
    }

    @Test
    fun theAppKeepsItWhenItGoesToTheBackground() = test { model ->
        model.write()
        model.pen.keepNow()
        assertEquals(emptyList<Draft>(), kept)
        model.pen.text("Hello")
        model.pen.keepNow()
        assertEquals("Hello", kept.single().text)
        assertNotNull("and stays open", model.writing.value)
    }

    @Test
    fun copiesOfFilesDoNotStayBehind() = test { model ->
        val copies = List(3) { File.createTempFile("rustle", null).apply { writeText("made up") } }
        fun file(at: Int, size: Long = 7) = DraftFile("notes.txt", "text/plain", size, copies[at].path)
        model.write()
        model.pen.add(Line.To, sofie)
        model.pen.attach(listOf(file(0), file(1)))
        model.pen.detach(file(1))
        assertEquals(listOf(true, false, true), copies.map { it.exists() })
        model.pen.attach(listOf(file(2, WriteModel.MOST_BYTES)))
        assertEquals(WriteModel.TOO_BIG, model.notices.first().text)
        assertEquals(listOf(true, false, false), copies.map { it.exists() })
        model.pen.send()
        assertEquals(listOf(copies[0].path), sent.single().files.map { it.path })
        assertFalse(copies[0].exists())
    }

    /** Like the bridge: the core keeps it even when the caller has given up, and then the id is not heard. */
    @Test
    fun aSaveThatIsRunningDoesNotLoseItsId() = runTest(UnconfinedTestDispatcher()) {
        val gate = CompletableDeferred<Unit>()
        val slow = object : MailCore by core {
            override suspend fun saveDraft(draft: Draft): Long {
                val id = core.saveDraft(draft)
                withContext(NonCancellable) { gate.await() }
                currentCoroutineContext().ensureActive()
                return id
            }
        }
        val model = AppModel(slow, backgroundScope)
        model.write()
        model.pen.text("Hel")
        advanceTimeBy(2_100)
        model.pen.text("Hello")
        gate.complete(Unit)
        advanceTimeBy(2_100)
        assertEquals(2, kept.size)
        assertNotNull("the same draft again", kept.last().id)
    }

    @Test
    fun aChangeThatWasUndoneIsKeptToo() = test { model ->
        model.write()
        model.pen.text("Wrong")
        advanceTimeBy(2_100)
        model.pen.text("")
        model.pen.back()
        assertEquals(listOf("Wrong", ""), kept.map { it.text })
    }

    @Test
    fun anotherSenderShowsTheTextOfTheCore() = test { model ->
        model.write()
        val before = model.pen.now.rewritten
        model.pen.from(2)
        assertEquals("-- \nthe other one", model.pen.now.draft.text)
        assertEquals("-- \nthe other one", model.pen.editor.text)
        assertEquals(before + 1, model.pen.now.rewritten)
        assertFalse(model.pen.now.busy)
    }

    @Test
    fun throwingAwayAnUntouchedDraftTellsTheCore() = test { model ->
        model.write()
        model.pen.throwAway()
        assertNull(model.writing.value)
        assertEquals(1, originals.size)
    }

    @Test
    fun aSlowFileGoesToItsOwnMailOrNowhere() = test { model ->
        val copy = File.createTempFile("rustle", null)
        val file = DraftFile("slow.txt", "text/plain", 1, copy.path)
        val first = CompletableDeferred<List<DraftFile>>()
        model.write()
        model.pen.add(Line.To, sofie)
        model.attach { first.await() }
        model.pen.send()
        assertEquals("The file is still being added.", model.pen.now.error)
        assertEquals(emptyList<Draft>(), sent)
        model.pen.back()
        model.write()
        first.complete(listOf(file))
        assertEquals(emptyList<DraftFile>(), model.pen.now.draft.files)
        assertFalse(copy.exists())
        model.attach { listOf(file) }
        assertEquals(listOf(file), model.pen.now.draft.files)
    }

    @Test
    fun theUndoNoticeIsStillThereForANewScreen() = runTest(UnconfinedTestDispatcher()) {
        var time = 1_000L
        val model = AppModel(core, backgroundScope, clock = { time })
        model.write()
        model.pen.add(Line.To, sofie)
        model.pen.send()
        time += 4_000
        val held = model.held()!!
        assertEquals("Undo", held.action)
        assertEquals(6_000L, model.left(held))
        time += 6_000
        assertNull(model.held())
    }
}
