package com.j3vb.rustle

import com.j3vb.rustle.core.MailFilter
import com.j3vb.rustle.core.MailRow
import com.j3vb.rustle.sample.SampleCore
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class TriageTest {
    private fun test(body: suspend TestScope.(AppModel) -> Unit) =
        runTest(UnconfinedTestDispatcher()) { body(AppModel(SampleCore(1_797_000_000), backgroundScope)) }

    private val AppModel.rows: List<MailRow> get() = list.value!!.list.rows

    private fun TestScope.waitItOut() {
        advanceTimeBy(UNDO_WAIT + 10_000)
        runCurrent()
    }

    @Test
    fun aDeletedMailIsGoneAtOnceAndUndoBringsItBack() = test { model ->
        val first = model.rows[0]
        model.triage.delete(listOf(first))
        assertEquals(8, model.rows.size)
        assertEquals("Deleted", model.triage.undoable.value)
        model.triage.undo()
        assertEquals(first, model.rows[0])
        waitItOut()
        assertEquals(9, model.rows.size)
    }

    @Test
    fun afterTheWaitTheMailIsReallyMoved() = test { model ->
        val first = model.rows[0]
        model.triage.archive(listOf(first))
        waitItOut()
        assertNull(model.triage.undoable.value)
        assertTrue(model.triage.gone.value.isEmpty())
        assertFalse(model.rows.any { it.id == first.id })
    }

    @Test
    fun aSecondSwipeDoesTheFirstOneForGood() = test { model ->
        val (first, second) = model.rows
        model.triage.delete(listOf(first))
        model.triage.delete(listOf(second))
        model.triage.undo()
        waitItOut()
        assertEquals(8, model.rows.size)
        assertTrue(model.rows.any { it.id == second.id })
        assertFalse(model.rows.any { it.id == first.id })
    }

    @Test
    fun pickedMailsAreMarkedTogetherAndThenNoLongerPicked() = test { model ->
        model.rows.take(2).forEach(model.triage::pick)
        assertEquals(2, model.triage.picked.value.size)
        model.triage.read(model.rows.take(2))
        assertTrue(model.triage.picked.value.isEmpty())
        assertEquals(0, model.list.value!!.list.unread)
    }

    @Test
    fun anotherFilterStopsThePicking() = test { model ->
        model.triage.pick(model.rows[0])
        model.show(MailFilter.Unread)
        assertTrue(model.triage.picked.value.isEmpty())
    }

    @Test
    fun theNextMailIsTheOneUnderItAlsoWhenReadingTakesItOffTheList() = test { model ->
        model.show(MailFilter.Unread)
        val (first, second) = model.rows
        model.open(first)
        assertNull(model.neighbour(-1))
        model.openNeighbour(1)
        assertEquals(second.id, model.reading.value!!.row.id)
        assertEquals(first.id, model.neighbour(-1)!!.id)
    }
}
