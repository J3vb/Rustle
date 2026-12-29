// A crash of the Kotlin side is written next to the Rust logs, so it can be sent along with them.
package com.j3vb.rustle.core

import java.io.File
import java.io.IOException
import java.time.Instant

/** The name the Rust bundle looks for. */
private const val NAME = "crash.txt"

object CrashFile {
    private var installed = false

    /** Keep the last crash in [folder]. Android still gets to handle it as before. */
    @Synchronized
    fun keep(folder: File) {
        if (installed) return
        installed = true
        val before = Thread.getDefaultUncaughtExceptionHandler()
        Thread.setDefaultUncaughtExceptionHandler { thread, crash ->
            write(folder, thread.name, crash)
            before?.uncaughtException(thread, crash)
        }
    }

    fun write(folder: File, thread: String, crash: Throwable) {
        try {
            folder.mkdirs()
            File(folder, NAME).writeText("${Instant.now()} on $thread\n${crash.stackTraceToString()}")
        } catch (_: IOException) {
            // A full phone must not hide the crash itself.
        }
    }
}
