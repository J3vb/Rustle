# Rules for the code shrinker of the release build.

# The bridge to the Rust core: UniFFI's Kotlin code is called through JNA, which looks
# classes, fields and methods up by name.
-keep class com.sun.jna.** { *; }
-keep class uniffi.** { *; }
-dontwarn java.awt.**

# Called by name from Rust.
-keep class com.j3vb.rustle.core.NativeInit { *; }
-keep class org.rustls.platformverifier.** { *; }
