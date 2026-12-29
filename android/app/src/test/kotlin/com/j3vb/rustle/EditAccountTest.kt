package com.j3vb.rustle

import com.j3vb.rustle.core.Account
import com.j3vb.rustle.core.AccountColour
import com.j3vb.rustle.core.FolderRole
import com.j3vb.rustle.core.MailCore
import com.j3vb.rustle.core.Servers
import com.j3vb.rustle.sample.SampleCore
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class EditAccountTest {
    /** Keeps what it was asked, and can let a sign-in or a removal wait. */
    private class Slow(private val core: MailCore = SampleCore(1_797_000_000)) : MailCore by core {
        val names = mutableListOf<String>()
        val signIns = mutableListOf<Servers?>()
        val signatures = mutableListOf<String>()
        var wait: CompletableDeferred<Unit>? = null

        override suspend fun setName(account: Long, name: String) {
            names += name
            core.setName(account, name)
        }

        override suspend fun setSignature(account: Long, text: String) {
            signatures += text
            core.setSignature(account, text)
        }

        override suspend fun signIn(account: Long, password: String, servers: Servers?) {
            wait?.await()
            core.signIn(account, password, servers)
            signIns += servers
        }

        override suspend fun removeAccount(account: Long) {
            wait?.await()
            core.removeAccount(account)
        }
    }

    private val core = Slow()

    private fun test(body: suspend TestScope.(AppModel) -> Unit) =
        runTest(UnconfinedTestDispatcher()) { body(AppModel(core, backgroundScope)) }

    private fun AppModel.account(name: String): Account = accounts.value!!.first { it.name == name }

    private fun AppModel.edit(name: String): EditAccount {
        settings.open(SettingsPage.Accounts)
        editAccount(account(name))
        return editing.value!!
    }

    private val EditAccount.now get() = form.value

    @Test
    fun aNameIsKeptAfterTypingAndNotForEveryLetter() = test { model ->
        val page = model.edit("Work")
        page.name("Al")
        advanceTimeBy(100)
        page.name("Alex ")
        advanceTimeBy(700)
        assertEquals(listOf("Alex"), core.names)
        model.account("Alex")
    }

    @Test
    fun goingBackAtOnceKeepsTheNameToo() = test { model ->
        val page = model.edit("Work")
        page.name("Alex")
        page.back()
        assertNull(model.editing.value)
        advanceTimeBy(1_000)
        assertEquals(listOf("Alex"), core.names)
    }

    @Test
    fun aSignatureIsKeptAfterTypingAndOnTheWayOut() = test { model ->
        val page = model.edit("Work")
        page.signature("Greet")
        advanceTimeBy(100)
        page.signature("Greetings,\nAlex\n")
        advanceTimeBy(700)
        assertEquals(listOf("Greetings,\nAlex"), core.signatures)
        page.signature("")
        page.back()
        assertEquals(listOf("Greetings,\nAlex", ""), core.signatures)
        assertEquals("", model.account("Work").signature)
    }

    @Test
    fun anEmptyNameIsNotKept() = test { model ->
        val page = model.edit("Work")
        page.name("  ")
        page.back()
        assertEquals(emptyList<String>(), core.names)
    }

    @Test
    fun aColourShowsAtOnce() = test { model ->
        model.edit("Work").colour(AccountColour.Sky)
        assertEquals(AccountColour.Sky, model.account("Work").colour)
    }

    @Test
    fun aRefusedPasswordSaysWhyAndAGoodOneEmptiesTheField() = test { model ->
        val page = model.edit("Work")
        page.signIn()
        assertEquals("Enter your password.", page.now.error)
        page.password("wrong")
        assertNull(page.now.error)
        page.signIn()
        assertNotNull(page.now.error)
        assertFalse(page.now.busy)
        page.password("made up")
        page.signIn()
        assertEquals(listOf<Servers?>(null), core.signIns)
        assertEquals("", page.now.password)
        assertEquals(1, page.now.signedIn)
    }

    @Test
    fun otherServersAreOnlyKeptWithAPasswordThatWorks() = test { model ->
        val page = model.edit("Work")
        page.openServers()
        page.incoming(page.now.servers!!.incoming.copy(host = "mail.work.example"))
        page.password("wrong")
        page.signIn()
        assertEquals("imap.work.example", model.account("Work").servers!!.incoming.host)
        page.incoming(page.now.servers!!.incoming.copy(port = "a lot"))
        page.signIn()
        assertEquals("Fill in the incoming server and its port.", page.now.error)
        page.incoming(page.now.servers!!.incoming.copy(port = "993"))
        page.password("made up")
        page.signIn()
        assertEquals("mail.work.example", model.account("Work").servers!!.incoming.host)
        assertNull(model.editing.value)
    }

    @Test
    fun leavingTheServersForgetsWhatWasTyped() = test { model ->
        val page = model.edit("Work")
        page.openServers()
        page.password("made up")
        page.back()
        assertNull(page.now.servers)
        assertEquals("", page.now.password)
        assertNotNull(model.editing.value)
    }

    @Test
    fun goingBackStopsTheSignIn() = test { model ->
        core.wait = CompletableDeferred()
        val page = model.edit("Work")
        page.password("made up")
        page.signIn()
        assertTrue(page.now.busy)
        page.back()
        core.wait!!.complete(Unit)
        assertEquals(emptyList<Servers?>(), core.signIns)
    }

    @Test
    fun anAccountOnlyGoesAfterTheQuestion() = test { model ->
        val page = model.edit("Work")
        page.askToRemove()
        page.back()
        assertFalse(page.now.asking)
        model.account("Work")
        page.askToRemove()
        core.wait = CompletableDeferred()
        page.remove()
        page.back()
        assertTrue("it cannot be stopped halfway", page.now.asking)
        core.wait!!.complete(Unit)
        assertNull(model.editing.value)
        assertEquals(listOf("Home", "Club"), model.accounts.value!!.map { it.name })
        assertEquals(SettingsPage.Accounts, model.settings.page.value)
    }

    @Test
    fun theListLeavesTheFoldersOfAnAccountThatWent() = test { model ->
        val work = model.account("Work")
        model.goTo(work.folders.first { it.role == FolderRole.Sent }.id)
        model.edit("Work").remove()
        assertNull(model.place.value.folder)
    }

    @Test
    fun withoutAnyAccountLeftTheAppAsksForOne() = test { model ->
        for (name in listOf("Home", "Work", "Club")) model.edit(name).remove()
        assertNotNull(model.adding.value)
        assertTrue(model.adding.value!!.first)
        assertNull(model.settings.page.value)
    }

    @Test
    fun thePasswordIsNotInTheTextOfTheForm() {
        assertFalse("secret" in EditForm("Work", password = "secret").toString())
    }
}
