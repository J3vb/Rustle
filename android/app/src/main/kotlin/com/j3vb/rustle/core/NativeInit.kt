// Loads the Rust library and hands it the phone's certificate checker, once, before any connection.
package com.j3vb.rustle.core

import android.content.Context

object NativeInit {
    private var done = false

    private external fun init(context: Context)

    @Synchronized
    fun load(context: Context) {
        if (done) return
        System.loadLibrary("rustle_mobile")
        init(context.applicationContext)
        done = true
    }
}
