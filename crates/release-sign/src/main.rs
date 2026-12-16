//! `rustle-release-sign <file> <version>`: writes `<file>.minisig` for the auto-updater.
//!
//! Reads the secret release key from `RUSTLE_UPDATE_KEY` (the whole minisign key file, no password).
//! Used by `.github/workflows/release.yml`; see `docs/releasing.md`.

use rustle_release_sign::{SHIPPED_KEY, sign_release};

#[expect(clippy::print_stdout, reason = "the release job shows what was signed")]
fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [file, version] = args.as_slice() else {
        return Err("usage: rustle-release-sign <file> <version>".into());
    };
    let secret = std::env::var("RUSTLE_UPDATE_KEY").map_err(|_| "RUSTLE_UPDATE_KEY is not set".to_string())?;
    let data = std::fs::read(file).map_err(|e| format!("{file}: {e}"))?;
    let signature = sign_release(&secret, SHIPPED_KEY, &data, version)?;
    std::fs::write(format!("{file}.minisig"), signature).map_err(|e| format!("{file}.minisig: {e}"))?;
    println!("signed {file} for version {version}");
    Ok(())
}
