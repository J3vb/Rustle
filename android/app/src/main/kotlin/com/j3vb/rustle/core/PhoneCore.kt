// The mail of this phone: the Rust core with its files in the app's private folder.
package com.j3vb.rustle.core

import android.content.Context
import uniffi.rustle_mobile.Mailbox

fun phoneCore(context: Context): MailCore {
    val app = context.applicationContext
    return BridgeCore({ listener ->
        NativeInit.load(app)
        Mailbox.open(app.filesDir.absolutePath, PhoneKeystore(app), listener)
    })
}
