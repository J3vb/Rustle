package com.j3vb.rustle

import java.time.LocalDate
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class LogFileTest {
    @get:Rule
    val dir = TemporaryFolder()

    @Test
    fun onlyTheNewLogFileStays() {
        val folder = dir.root.resolve("logs-out")
        folder.mkdirs()
        folder.resolve("old.zip").writeText("old")
        val made = freshLogs(folder) { it.writeText("new") }
        assertEquals(listOf(made.name), folder.list()?.toList())
        assertEquals("rustle-logs-2026-12-29.zip", logFileName(LocalDate.of(2026, 12, 29)))
    }
}
