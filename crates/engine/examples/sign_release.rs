//! Signs a release file for the auto-updater (used by `.github/workflows/release.yml`).
//!
//! `cargo run -p rustle-engine --example sign_release -- rustle.exe 0.2.0`
//!
//! Reads the secret release key (a minisign key without a password) from the
//! `RUSTLE_UPDATE_KEY` environment variable and writes `rustle.exe.minisig` with
//! the trusted comment `rustle 0.2.0`. It then checks the new signature with the
//! key Rustle ships (`update-key.pub`), so a wrong secret never reaches a release.

use rustle_engine::update::{SIGNING_KEY, check_signature};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [file, version] = args.as_slice() else {
        return Err("usage: sign_release <file> <version>".into());
    };
    let secret = std::env::var("RUSTLE_UPDATE_KEY").map_err(|_| "RUSTLE_UPDATE_KEY is not set")?;
    let key = minisign::SecretKeyBox::from_string(&secret)?.into_unencrypted_secret_key()?;
    let data = std::fs::read(file)?;
    let comment = format!("rustle {version}");
    let signature = minisign::sign(None, &key, data.as_slice(), Some(&comment), Some("Rustle release"))?.into_string();
    check_signature(&data, signature.as_bytes(), version, SIGNING_KEY)
        .map_err(|e| format!("the secret key does not match update-key.pub: {e}"))?;
    std::fs::write(format!("{file}.minisig"), signature)?;
    println!("signed {file} as \"{comment}\"");
    Ok(())
}
