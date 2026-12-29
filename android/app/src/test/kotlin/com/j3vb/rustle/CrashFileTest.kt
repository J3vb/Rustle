package com.j3vb.rustle

import com.j3vb.rustle.core.CrashFile
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class CrashFileTest {
    @get:Rule
    val dir = TemporaryFolder()

    @Test
    fun theLastCrashIsKept() {
        val logs = dir.root.resolve("logs")
        CrashFile.write(logs, "main", IllegalStateException("first"))
        CrashFile.write(logs, "main", IllegalStateException("second"))
        val text = logs.resolve("crash.txt").readText()
        assertTrue(text, "IllegalStateException: second" in text && "first" !in text)
    }
}
