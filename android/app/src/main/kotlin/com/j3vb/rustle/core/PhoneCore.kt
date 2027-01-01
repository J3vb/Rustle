// The mail of this phone: the Rust core with its files in the app's private folder.
package com.j3vb.rustle.core

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.Uri
import java.io.File
import uniffi.rustle_mobile.Mailbox

fun phoneCore(
    context: Context,
    before: () -> Unit = {},
    tell: (List<Arrival>) -> Unit = {},
    keep: (String) -> Boolean = { false },
): MailCore {
    val app = context.applicationContext
    CrashFile.keep(File(app.filesDir, "logs"))
    return BridgeCore(
        { listener ->
            before()
            NativeInit.load(app)
            Mailbox.open(app.filesDir.absolutePath, PhoneKeystore(app), listener)
        },
        browse = { url -> openInBrowser(app, url) },
        tell = tell,
        keep = keep,
    )
}

private fun openInBrowser(app: Context, url: String): Boolean = try {
    app.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    true
} catch (e: ActivityNotFoundException) {
    false
}
