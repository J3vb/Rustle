package com.j3vb.rustle

import com.j3vb.rustle.core.Account
import com.j3vb.rustle.core.CoreException
import com.j3vb.rustle.core.FolderRole
import com.j3vb.rustle.core.MailCore
import com.j3vb.rustle.core.MailFilter
import com.j3vb.rustle.core.MailList
import com.j3vb.rustle.core.MailRow
import com.j3vb.rustle.core.OpenMail
import com.j3vb.rustle.sample.SampleCore
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class AppModelTest {
    private fun test(core: MailCore = SampleCore(1_797_000_000), body: suspend TestScope.(AppModel) -> Unit) =
        runTest(UnconfinedTestDispatcher()) { body(AppModel(core, backgroundScope)) }

    private val AppModel.rows: List<MailRow> get() = list.value!!.list.rows

    @Test
    fun theFiltersShowOnlyWhatTheySay() = test { model ->
        assertEquals(9, model.rows.size)
        model.show(MailFilter.Unread)
        assertEquals(listOf("Kade & Co", "Lotte Janssens"), model.rows.map { it.from })
        model.show(MailFilter.Flagged)
        assertTrue(model.rows.isNotEmpty() && model.rows.all { it.flagged })
        model.show(MailFilter.HasFiles)
        assertTrue(model.rows.isNotEmpty() && model.rows.all { it.hasFiles })
        assertEquals("the count is for the whole Inbox", 2, model.list.value!!.list.unread)
    }

    @Test
    fun openingAMailMarksItRead() = test { model ->
        model.open(model.rows[0])
        assertNotNull(model.reading.value!!.mail)
        assertFalse(model.rows[0].unread)
        assertEquals(1, model.list.value!!.list.unread)
    }

    @Test
    fun theHeadIsThereBeforeTheMailAndALateMailDoesNotReplaceAnother() {
        val late = CompletableDeferred<Unit>()
        val core = object : MailCore by SampleCore(1_797_000_000) {
            private val sample = SampleCore(1_797_000_000)
            override suspend fun open(mail: Long): OpenMail {
                if (mail == 1L) late.await()
                return sample.open(mail)
            }
        }
        test(core) { model ->
            val (first, second) = model.rows
            model.open(first)
            assertEquals(first, model.reading.value!!.row)
            assertNull(model.reading.value!!.mail)
            model.close()
            model.open(second)
            late.complete(Unit)
            assertEquals(second.id, model.reading.value!!.mail!!.row.id)
        }
    }

    @Test
    fun showPicturesOpensTheMailAgainWithThem() = test { model ->
        val asked = "/pic?src=https%3A%2F%2Fkade.example%2Fparcel.png"
        model.open(model.rows[0])
        assertTrue(model.reading.value!!.mail!!.picturesHidden)
        assertNull(model.picture(1, asked))
        model.showPictures()
        assertFalse(model.reading.value!!.mail!!.picturesHidden)
        assertNotNull(model.picture(1, asked))
    }

    @Test
    fun theFlagGoesOnAndOffAgain() = test { model ->
        model.open(model.rows[0])
        model.toggleFlag()
        assertTrue(model.reading.value!!.row.flagged)
        assertTrue(model.rows[0].flagged)
        model.toggleFlag()
        assertFalse(model.rows[0].flagged)
    }

    @Test
    fun archiveAndDeleteGoBackToTheList() = test { model ->
        model.open(model.rows[0])
        model.archive()
        assertNull(model.reading.value)
        model.open(model.rows[0])
        model.delete()
        assertNull(model.reading.value)
        assertEquals(7, model.rows.size)
    }

    @Test
    fun aDeleteThatFailsKeepsTheMailOpenAndSaysWhy() {
        val core = object : MailCore by SampleCore(1_797_000_000) {
            override suspend fun delete(mails: List<Long>) = throw CoreException("There is no Trash folder.")
        }
        test(core) { model ->
            model.open(model.rows[0])
            model.delete()
            assertNotNull(model.reading.value)
            assertEquals("There is no Trash folder.", model.notices.first())
        }
    }

    @Test
    fun aMailThatCannotBeReadSaysWhy() {
        val core = object : MailCore by SampleCore(1_797_000_000) {
            override suspend fun open(mail: Long) = throw CoreException("No connection.")
        }
        test(core) { model ->
            model.open(model.rows[0])
            assertEquals("No connection.", model.reading.value!!.error)
            assertTrue("a mail that did not open stays unread", model.rows[0].unread)
        }
    }

    @Test
    fun theEndOfTheListAsksForMoreOnlyWhileThereIsMore() {
        val limits = mutableListOf<Int>()
        val all = List(450) { MailRow(it.toLong(), "x", "y", 0, unread = false, flagged = false, hasFiles = false) }
        val core = object : MailCore by SampleCore(1_797_000_000) {
            override fun mails(folder: Long?, filter: MailFilter, limit: Int): Flow<MailList> {
                limits += limit
                return flowOf(MailList(all.take(limit), 0, all.size > limit))
            }
        }
        test(core) { model ->
            repeat(5) { model.loadMore() }
            assertEquals(listOf(200, 400, 600), limits)
            assertEquals(450, model.rows.size)
        }
    }

    @Test
    fun everyFolderHasItsOwnMail() = test { model ->
        val home = model.accounts.value!!.first()
        val drafts = home.folders.first { it.role == FolderRole.Drafts }
        assertEquals(2, drafts.total)
        model.show(MailFilter.Unread)
        model.goTo(drafts.id)
        assertEquals("another folder starts without a filter", MailFilter.All, model.place.value.filter)
        assertEquals(2, model.rows.size)
        model.goTo(null)
        assertEquals(9, model.rows.size)
    }

    @Test
    fun theCountsInTheMenuFollowTheMail() = test { model ->
        fun home(role: FolderRole) = model.accounts.value!!.first().folders.first { it.role == role }
        assertEquals(1, home(FolderRole.Inbox).unread)
        model.open(model.rows[0])
        assertEquals(0, home(FolderRole.Inbox).unread)
        model.archive()
        assertEquals(1, home(FolderRole.Archive).total)
    }

    @Test
    fun withoutAnAccountTheFirstScreenIsAddingOne() {
        val accounts = MutableStateFlow(emptyList<Account>())
        val core = object : MailCore by SampleCore(1_797_000_000) {
            override val accounts = accounts
        }
        test(core) { model ->
            val adding = model.adding.value!!
            assertTrue(adding.first)
            adding.back()
            assertNotNull("there is nothing to go back to", model.adding.value)
        }
    }

    @Test
    fun withAnAccountTheAppStartsWithTheMail() = test { model ->
        assertNull(model.adding.value)
        model.addAccount()
        assertFalse(model.adding.value!!.first)
        model.adding.value!!.back()
        assertNull(model.adding.value)
    }
}
