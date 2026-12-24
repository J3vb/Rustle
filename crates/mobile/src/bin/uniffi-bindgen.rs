//! Writes the Kotlin code for the library: `cargo run -p rustle-mobile --features bindgen
//! --bin uniffi-bindgen -- generate --library <librustle_mobile.so> --language kotlin --out-dir <dir>`.

fn main() {
    uniffi::uniffi_bindgen_main()
}
