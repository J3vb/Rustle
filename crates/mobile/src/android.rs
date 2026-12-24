//! What Android needs once, before the first connection: the phone's certificate
//! verifier has to be handed the app. Kotlin side:
//! `object com.j3vb.rustle.core.NativeInit { external fun init(context: Context) }`.

#![expect(unsafe_code, reason = "JNI looks the start hook up by its exported name")]

use jni::EnvUnowned;
use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::JObject;

// SAFETY: the name is the one JNI looks up for `NativeInit.init`, and nothing else defines it.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_j3vb_rustle_core_NativeInit_init<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    context: JObject<'local>,
) {
    env.with_env(|env| rustls_platform_verifier::android::init_with_env(env, context))
        .resolve::<ThrowRuntimeExAndDefault>();
}
