// Makes the file with the logs that can be sent along with a problem. The Rust core writes and scrubs it.
package com.j3vb.rustle.core

import android.content.Context
import android.os.Build
import java.io.File
import java.io.IOException
import uniffi.rustle_mobile.supportBundle
import uniffi.rustle_mobile.CoreException as RustException

/** Write it to [to]. The message of the exception is for the person. */
fun writeLogs(context: Context, to: File) {
    val version = context.packageManager.getPackageInfo(context.packageName, 0).versionName.orEmpty()
    val model = "${Build.MANUFACTURER} ${Build.MODEL}"
    try {
        supportBundle(context.filesDir.absolutePath, to.absolutePath, version, Build.VERSION.RELEASE.orEmpty(), model)
    } catch (e: RustException.Failed) {
        throw IOException(e.reason)
    }
}
