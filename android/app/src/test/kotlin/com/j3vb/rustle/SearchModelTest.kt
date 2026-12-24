package com.j3vb.rustle

import com.j3vb.rustle.core.MailCore
import com.j3vb.rustle.core.MailList
import com.j3vb.rustle.core.Where
import com.j3vb.rustle.sample.SampleCore
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class SearchModelTest {
    private val asked = mutableListOf<String>()
    private val sample = SampleCore(1_797_000_000)
    private val core = object : MailCore by sample {
        override fun search(words: String, where: Where, limit: Int): Flow<MailList> {
            asked += words
            return sample.search(words, where, limit)
        }
    }

    private fun test(body: suspend TestScope.(AppModel, SearchModel) -> Unit) = runTest(UnconfinedTestDispatcher()) {
        val model = AppModel(core, backgroundScope)
        model.startSearch()
        body(model, model.search.value!!)
    }

    private val SearchModel.subjects: List<String> get() = found.value!!.list.rows.map { it.subject }

    @Test
    fun itSearchesOnceTheTypingStops() = test { _, search ->
        search.type("prin")
        advanceTimeBy(100)
        search.type("printer")
        advanceTimeBy(300)
        assertEquals(listOf("printer"), asked)
        assertEquals(listOf("Re: printer files"), search.subjects)
        search.type("printer ")
        advanceTimeBy(300)
        assertEquals("a space more is the same question", 1, asked.size)
    }

    @Test
    fun aFilterThatWaitsForANameFindsNothingYet() = test { _, search ->
        search.add("from:")
        advanceTimeBy(300)
        assertNull(search.found.value)
        search.type("from:Lotte")
        advanceTimeBy(300)
        assertEquals(listOf("Saturday plans"), search.subjects.take(1))
    }

    @Test
    fun filtersComeBehindTheTextAndGoOutAgain() = test { _, search ->
        search.type("bill")
        search.add("has:file ")
        assertEquals("bill has:file ", search.typed.value.text)
        search.toggle("is:unread")
        assertEquals("bill has:file is:unread ", search.typed.value.text)
        search.toggle("has:file")
        assertEquals("bill is:unread ", search.typed.value.text)
    }

    @Test
    fun itLooksOnlyWhereItIsTold() = test { model, search ->
        search.type("is:flagged")
        search.look(Where.InAccount(model.accounts.value!!.first().id))
        advanceTimeBy(300)
        assertEquals(emptyList<String>(), search.subjects)
        search.look(Where.InFolder(null))
        advanceTimeBy(300)
        assertEquals(listOf("Re: printer files"), search.subjects)
    }

    @Test
    fun aUsedSearchIsKeptOnceAndCanBeForgotten() = test { _, search ->
        search.type("printer files ")
        search.keep()
        assertEquals(listOf("printer files", "from:Lotte market"), search.recent.value)
        search.type("bill")
        search.keep()
        assertEquals("bill", search.recent.value.first())
        search.forget("bill")
        assertEquals(listOf("printer files", "from:Lotte market"), search.recent.value)
    }

    @Test
    fun backFromAMailTheResultsAreStillThere() = test { model, search ->
        search.run("printer")
        advanceTimeBy(300)
        model.open(search.found.value!!.list.rows.single())
        model.close()
        assertNotNull(model.search.value)
        assertEquals(1, search.subjects.size)
        model.endSearch()
        assertNull(model.search.value)
    }
}
