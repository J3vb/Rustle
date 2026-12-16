//! Checks a signed release the way installed copies of Rustle will (used by `.github/workflows/release.yml`).
//!
//! `cargo run -p rustle-engine --example check_release -- rustle.exe 0.2.0`
//!
//! Reads `rustle.exe` and `rustle.exe.minisig` and runs the app's own check with the key it ships
//! (`update-key.pub`). Needs no secret: the release is signed elsewhere (`crates/release-sign`).

#![expect(clippy::print_stdout, reason = "the release job shows what was checked")]

use rustle_engine::update::{SIGNING_KEY, check_signature};

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [file, version] = args.as_slice() else {
        return Err("usage: check_release <file> <version>".into());
    };
    let data = std::fs::read(file).map_err(|e| format!("{file}: {e}"))?;
    let signature = std::fs::read(format!("{file}.minisig")).map_err(|e| format!("{file}.minisig: {e}"))?;
    check_signature(&data, &signature, version, SIGNING_KEY)?;
    println!("{file} is signed by the release key as \"rustle {version}\"");
    Ok(())
}
