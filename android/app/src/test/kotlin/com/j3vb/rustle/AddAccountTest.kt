package com.j3vb.rustle

import com.j3vb.rustle.core.MailCore
import com.j3vb.rustle.core.NewAccount
import com.j3vb.rustle.core.Security
import com.j3vb.rustle.core.Servers
import com.j3vb.rustle.sample.SampleCore
import java.util.UUID
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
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
class AddAccountTest {
    /** Remembers what it was asked, and answers like the sample mail. */
    private class Asked(private val sample: MailCore = SampleCore(1_797_000_000)) : MailCore by sample {
        val looked = mutableListOf<String>()
        val added = mutableListOf<NewAccount>()
        var wait: CompletableDeferred<Unit>? = null

        override suspend fun findServers(address: String): Servers? {
            looked += address
            return sample.findServers(address)
        }

        override suspend fun addAccount(account: NewAccount) {
            wait?.await()
            sample.addAccount(account)
            added += account
        }
    }

    private val core = Asked()
    private val secret = UUID.randomUUID().toString()

    private fun test(body: suspend TestScope.(AppModel, AddAccount) -> Unit) = runTest(UnconfinedTestDispatcher()) {
        val model = AppModel(core, backgroundScope)
        model.addAccount()
        val add = model.adding.value!!
        add.otherMail()
        body(model, add)
    }

    private val AddAccount.now: AccountForm get() = form.value!!

    @Test
    fun theServersAreLookedUpOnceTheTypingStops() = test { _, add ->
        add.address("sam@example.co")
        advanceTimeBy(300)
        add.address("sam@example.com")
        advanceTimeBy(700)
        assertEquals(listOf("sam@example.com"), core.looked)
        assertTrue(add.now.found)
        assertEquals(ServerFields("imap.example.com", "993", Security.Tls), add.now.incoming)
    }

    @Test
    fun addingClosesTheFormAndShowsTheAccount() = test { model, add ->
        add.address(" sam@example.com ")
        add.password(secret)
        advanceTimeBy(700)
        add.check()
        assertNull(model.adding.value)
        assertEquals("without a name it is called after the address", "sam@example.com", core.added.single().name)
        assertEquals("sam@example.com", model.accounts.value!!.last().address)
    }

    @Test
    fun aRefusedLoginKeepsTheFormAndSaysWhy() = test { model, add ->
        add.address("sam@example.com")
        add.password("wrong")
        add.check()
        assertEquals("The server does not accept this address and password.", add.now.error)
        assertFalse(add.now.busy)
        assertEquals("sam@example.com", add.now.address)
        add.password(secret)
        assertNull("typing takes the error away", add.now.error)
        assertEquals(3, model.accounts.value!!.size)
    }

    @Test
    fun thePasswordNeverGoesToTheServersOfAnEarlierAddress() = test { _, add ->
        add.address("sam@example.com")
        add.password(secret)
        advanceTimeBy(700)
        add.address("sam@other.example")
        // Tapped before the typing pause is over.
        add.check()
        assertEquals("imap.other.example", core.added.single().servers.incoming.host)
    }

    @Test
    fun serversThatAreNotFoundAreTypedByHand() = test { _, add ->
        add.address("sam@unknown.example")
        add.password(secret)
        add.check()
        assertTrue(add.now.editing)
        assertEquals("Fill in the incoming server and its port.", add.now.error)
        add.incoming(ServerFields("mail.unknown.example", "143", Security.StartTls))
        add.outgoing(ServerFields("mail.unknown.example", "70000"))
        add.check()
        assertEquals("Fill in the outgoing server and its port.", add.now.error)
        add.outgoing(ServerFields("mail.unknown.example", "465"))
        add.address("sam@unknown.example.org")
        assertEquals("another address keeps them", "mail.unknown.example", add.now.incoming.host)
        add.check()
        assertEquals(143, core.added.single().servers.incoming.port)
    }

    @Test
    fun whatIsMissingIsSaid() = test { _, add ->
        add.check()
        assertEquals("Enter your mail address.", add.now.error)
        add.address("sam@example")
        add.check()
        assertEquals("Enter your mail address.", add.now.error)
        add.address("sam@example.com")
        add.check()
        assertEquals("Enter your password.", add.now.error)
        assertTrue(core.added.isEmpty())
    }

    @Test
    fun whileTheLoginIsCheckedNothingChangesAndBackStopsIt() = test { model, add ->
        core.wait = CompletableDeferred()
        add.address("sam@example.com")
        add.password(secret)
        add.check()
        assertTrue(add.now.busy)
        add.address("someone@else.example")
        assertEquals("sam@example.com", add.now.address)
        add.back()
        core.wait!!.complete(Unit)
        assertNull("back at the choices", add.form.value)
        assertTrue(core.added.isEmpty())
        add.back()
        assertNull(model.adding.value)
    }

    @Test
    fun thePasswordIsNotInTheTextOfTheForm() {
        assertFalse(AccountForm(address = "sam@example.com", password = secret).toString().contains(secret))
    }
}
