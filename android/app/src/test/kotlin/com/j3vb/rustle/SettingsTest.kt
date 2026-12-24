package com.j3vb.rustle

import com.j3vb.rustle.core.FolderRole
import com.j3vb.rustle.core.MailCore
import com.j3vb.rustle.core.MailFilter
import com.j3vb.rustle.core.MailList
import com.j3vb.rustle.sample.SampleCore
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class SettingsTest {
    private fun test(core: MailCore = SampleCore(1_797_000_000), body: suspend TestScope.(AppModel) -> Unit) =
        runTest(UnconfinedTestDispatcher()) { body(AppModel(core, backgroundScope)) }

    @Test
    fun theChoicesAreThereAgainAfterAFreshStart() {
        val file = InMemory()
        val first = SettingsModel(file)
        assertEquals(Settings(), first.settings.value)
        first.textSize(TextSize.Large)
        first.markRead(MarkRead.AfterAMoment)
        first.alwaysShowPictures(true)
        assertEquals(Settings(TextSize.Large, MarkRead.AfterAMoment, true), SettingsModel(file).settings.value)
    }

    @Test
    fun oneUnknownValueDoesNotResetTheOthers() {
        val file = InMemory()
        SettingsModel(file).alwaysShowPictures(true)
        file.write("text size", "Gigantic")
        assertEquals(Settings(alwaysShowPictures = true), SettingsModel(file).settings.value)
    }

    @Test
    fun backGoesFromAGroupToTheGroupsToTheMail() {
        val model = SettingsModel(InMemory())
        model.open()
        model.open(SettingsPage.Privacy)
        model.back()
        assertEquals(SettingsPage.Groups, model.page.value)
        model.back()
        assertNull(model.page.value)
    }

    @Test
    fun picturesShowByThemselvesOnlyWhenChosen() = test { model ->
        val row = model.list.value!!.list.rows[0]
        model.open(row)
        assertTrue(model.reading.value!!.mail!!.picturesHidden)
        model.settings.alwaysShowPictures(true)
        model.open(row)
        assertFalse(model.reading.value!!.mail!!.picturesHidden)
    }

    @Test
    fun picturesInJunkAlwaysAskFirst() {
        val sample = SampleCore(1_797_000_000)
        val core = object : MailCore by sample {
            // The sample has no junk, so the mail of the Inbox stands in every folder.
            override fun mails(folder: Long?, filter: MailFilter, limit: Int): Flow<MailList> =
                sample.mails(null, filter, limit)
        }
        test(core) { model ->
            model.settings.alwaysShowPictures(true)
            model.goTo(model.accounts.value!!.first().folders.first { it.role == FolderRole.Junk }.id)
            model.open(model.list.value!!.list.rows[0])
            assertTrue(model.reading.value!!.mail!!.picturesHidden)
        }
    }

    @Test
    fun aMailThatWasOnlyGlancedAtStaysUnreadWhenChosen() = test { model ->
        fun first() = model.list.value!!.list.rows[0]
        model.settings.markRead(MarkRead.AfterAMoment)
        model.open(first())
        advanceTimeBy(1_000)
        model.close()
        advanceTimeBy(5_000)
        assertTrue(first().unread)
        model.open(first())
        advanceTimeBy(2_100)
        assertFalse(first().unread)
    }
}
