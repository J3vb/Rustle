package com.j3vb.rustle

import com.j3vb.rustle.core.ComputerLink
import com.j3vb.rustle.core.CoreException
import com.j3vb.rustle.core.MailCore
import com.j3vb.rustle.core.Moved
import com.j3vb.rustle.sample.SampleCore
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.first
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
class FromComputerTest {
    /** The other end, which answers when the test says so. */
    private class Computer(sample: MailCore = SampleCore(1_797_000_000)) : MailCore by sample {
        val scanned = mutableListOf<String>()
        val answer = CompletableDeferred<String>()
        val confirm = CompletableDeferred<Moved>()
        var closed = 0

        override suspend fun scanComputer(qr: String): ComputerLink {
            scanned += qr
            val digits = answer.await()
            return object : ComputerLink {
                override val code = digits

                override suspend fun receive() = confirm.await()

                override fun close() {
                    closed++
                }
            }
        }
    }

    private val computer = Computer()

    private fun test(body: suspend TestScope.(AppModel, AddAccount, FromComputer) -> Unit) =
        runTest(UnconfinedTestDispatcher()) {
            val model = AppModel(computer, backgroundScope)
            model.addAccount()
            val add = model.adding.value!!
            add.fromComputer()
            body(model, add, add.computer.value!!)
        }

    @Test
    fun fromTheCodeToTheMail() = test { model, add, move ->
        assertEquals(MoveStep.Scan, move.step.value)
        move.read("one")
        assertEquals(MoveStep.Connect, move.step.value)
        computer.answer.complete("482 913")
        assertEquals(MoveStep.Compare("482 913"), move.step.value)
        assertTrue(move.needsScreen.first())
        computer.confirm.complete(Moved(2, listOf("Club: this kind of account is not on the phone yet.")))
        assertEquals(2, (move.step.value as MoveStep.Done).moved.added)
        assertEquals(1, computer.closed)
        assertFalse(move.needsScreen.first())
        add.ready()
        assertNull(model.adding.value)
    }

    @Test
    fun theCameraSeesTheCodeManyTimesButItIsUsedOnce() = test { _, _, move ->
        repeat(5) { move.read("one") }
        computer.answer.complete("482 913")
        move.read("two")
        assertEquals(listOf("one"), computer.scanned)
    }

    @Test
    fun aRefusedCodeSaysWhyAndCanBeScannedAgain() = test { _, _, move ->
        move.read("one")
        computer.answer.completeExceptionally(CoreException("The time ran out. Make a new QR code."))
        assertEquals(MoveStep.Failed("The time ran out. Make a new QR code."), move.step.value)
        assertFalse(move.needsScreen.first())
        move.scanAgain()
        assertEquals(MoveStep.Scan, move.step.value)
    }

    @Test
    fun cancelOnTheComputerHangsUp() = test { _, _, move ->
        move.read("one")
        computer.answer.complete("482 913")
        computer.confirm.completeExceptionally(CoreException("The transfer was cancelled on the computer."))
        assertEquals(MoveStep.Failed("The transfer was cancelled on the computer."), move.step.value)
        assertEquals(1, computer.closed)
    }

    @Test
    fun goingBackWhileTheComputerWaitsHangsUp() = test { model, add, move ->
        move.read("one")
        computer.answer.complete("482 913")
        add.back()
        assertEquals(1, computer.closed)
        assertNull(add.computer.value)
        assertNotNull(model.adding.value)
    }

    @Test
    fun backAfterTheAccountsCameGoesToTheMail() = test { model, add, move ->
        move.read("one")
        computer.answer.complete("482 913")
        computer.confirm.complete(Moved(1, emptyList()))
        add.back()
        assertNull(model.adding.value)
    }

    @Test
    fun backAfterNothingCameGoesToTheChoices() = test { model, add, move ->
        move.read("one")
        computer.answer.complete("482 913")
        computer.confirm.complete(Moved(0, listOf("Home: the phone could not keep it.")))
        add.back()
        assertNull(add.computer.value)
        assertNotNull(model.adding.value)
    }

    @Test
    fun byHandGoesToTheFormAndBackToTheChoices() = test { _, add, _ ->
        add.otherMail()
        assertNull(add.computer.value)
        assertNotNull(add.form.value)
        add.back()
        assertNull(add.form.value)
    }

    @Test
    fun theStepsNeverHoldTheScannedText() = test { _, _, move ->
        move.read("the-key")
        assertFalse(move.step.value.toString().contains("the-key"))
    }
}
