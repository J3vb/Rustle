// The name and place of the log file before it is shared or saved.
package com.j3vb.rustle

import java.io.File
import java.io.IOException
import java.time.LocalDate

fun logFileName(day: LocalDate = LocalDate.now()) = "rustle-logs-$day.zip"

/** A fresh one in [folder], which holds nothing else. [write] fills it. */
fun freshLogs(folder: File, write: (File) -> Unit): File {
    folder.deleteRecursively()
    if (!folder.mkdirs()) throw IOException("The log file could not be made.")
    return File(folder, logFileName()).also(write)
}
