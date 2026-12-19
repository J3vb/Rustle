//! Signs a release file with the secret release key and checks the result with the key Rustle ships.
//!
//! This crate depends on `minisign` alone, on purpose: the release workflow builds it in a job
//! without the key and runs only the finished program where the key is, so no build script or
//! other code of the app's many dependencies ever runs next to the key.

use std::io::Cursor;

use minisign::{PublicKeyBox, SecretKeyBox, SignatureBox};

/// The release key's public half, the same file the app builds in.
pub const SHIPPED_KEY: &str = include_str!("../../engine/update-key.pub");

/// The signed comment of a release: the app only accepts exactly this for that version.
pub fn release_comment(version: &str) -> String {
    format!("rustle {version}")
}

/// Signs `data` as release `version` with `secret` (a whole minisign key file without a password),
/// and returns the `.minisig` text only when `public` accepts it for that version.
pub fn sign_release(secret: &str, public: &str, data: &[u8], version: &str) -> Result<String, String> {
    if data.is_empty() {
        return Err("refusing to sign an empty file".into());
    }
    if version.is_empty()
        || version.starts_with(['v', 'V'])
        || version.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(format!("{version:?} is not a version"));
    }
    let secret = two_lines(secret);
    let key = SecretKeyBox::from_string(&secret)
        .and_then(SecretKeyBox::into_unencrypted_secret_key)
        .map_err(|e| format!("the secret key can't be read (it must have no password): {e}"))?;
    let comment = release_comment(version);
    let signature = minisign::sign(None, &key, data, Some(&comment), Some("Rustle release"))
        .map_err(|e| format!("signing failed: {e}"))?
        .into_string();
    check(public, data, &signature, version)?;
    Ok(signature)
}

/// A key file is two lines: an untrusted comment, then the key. A secret pasted as one
/// line (the newline lost, or only the key line copied) is put back into that shape.
/// The comment is not part of the key, so nothing about the key changes.
fn two_lines(secret: &str) -> String {
    let lines: Vec<&str> = secret.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    match lines.as_slice() {
        [one] => {
            match one.strip_prefix("untrusted comment:").and_then(|rest| rest.trim().rsplit_once(char::is_whitespace)) {
                Some((comment, key)) => format!("untrusted comment: {}\n{key}\n", comment.trim()),
                None if one.starts_with("untrusted comment:") => format!("{one}\n"),
                None => format!("untrusted comment: minisign secret key\n{one}\n"),
            }
        }
        _ => lines.join("\n") + "\n",
    }
}

fn check(public: &str, data: &[u8], signature: &str, version: &str) -> Result<(), String> {
    let public = PublicKeyBox::from_string(public)
        .and_then(PublicKeyBox::into_public_key)
        .map_err(|e| format!("the shipped key can't be read: {e}"))?;
    let signature = SignatureBox::from_string(signature).map_err(|e| format!("signature: {e}"))?;
    minisign::verify(&public, &signature, Cursor::new(data), true, false, false)
        .map_err(|e| format!("the secret key does not match the shipped key: {e}"))?;
    let signed = signature.trusted_comment().map_err(|e| format!("signature: {e}"))?;
    if signed != release_comment(version) {
        return Err(format!("the signature is not for version {version}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use minisign::{KeyAlgorithm, KeyPair};

    use super::*;

    fn key_files(alg: KeyAlgorithm) -> (String, String) {
        let pair = KeyPair::generate_unencrypted_keypair(alg).unwrap();
        (pair.sk.to_box(None).unwrap().into_string(), pair.pk.to_box().unwrap().into_string())
    }

    #[test]
    fn a_release_signed_here_is_accepted_by_the_app_for_that_version_only() {
        for alg in [KeyAlgorithm::SlhDsa, KeyAlgorithm::Ed25519] {
            let (secret, public) = key_files(alg);
            let signature = sign_release(&secret, &public, b"exe", "0.2.0").unwrap();
            let app = rustle_engine::update::check_signature;
            assert_eq!(app(b"exe", signature.as_bytes(), "0.2.0", &public), Ok(()), "{alg}");
            assert!(app(b"exe", signature.as_bytes(), "0.3.0", &public).is_err(), "other version");
            assert!(app(b"exf", signature.as_bytes(), "0.2.0", &public).is_err(), "other file");
        }
    }

    #[test]
    fn a_secret_that_does_not_match_the_shipped_key_signs_nothing() {
        let (secret, _) = key_files(KeyAlgorithm::SlhDsa);
        let (_, other_public) = key_files(KeyAlgorithm::SlhDsa);
        let err = sign_release(&secret, &other_public, b"exe", "0.2.0").unwrap_err();
        assert!(err.contains("does not match"));
        let err = sign_release(&secret, SHIPPED_KEY, b"exe", "0.2.0").unwrap_err();
        assert!(err.contains("does not match"), "a made-up key is not the release key");
    }

    #[test]
    fn a_key_with_a_password_or_a_bad_version_is_refused() {
        let pair = KeyPair::generate_encrypted_keypair(KeyAlgorithm::SlhDsa, Some("pw".into())).unwrap();
        let secret = pair.sk.to_box(None).unwrap().into_string();
        let public = pair.pk.to_box().unwrap().into_string();
        assert!(sign_release(&secret, &public, b"exe", "0.2.0").unwrap_err().contains("no password"));
        let (secret, public) = key_files(KeyAlgorithm::SlhDsa);
        assert!(sign_release(&secret, &public, b"exe", "").is_err());
        assert!(sign_release(&secret, &public, b"exe", "v0.2.0").is_err());
        assert!(sign_release(&secret, &public, b"exe", "V0.2.0").is_err());
        assert!(sign_release(&secret, &public, b"exe", "0.2.0\ttrusted").is_err());
        assert!(sign_release(&secret, &public, b"exe", "0.2.0\x00").is_err());
        assert!(sign_release(&secret, &public, b"exe", "0.2.0\x1b").is_err());
        assert!(sign_release(&secret, &public, b"", "0.2.0").is_err(), "empty release file must be rejected");
        assert!(sign_release("not a key", &public, b"exe", "0.2.0").is_err());
    }

    /// The first release (v0.1.0) stopped with "Missing encoded key in secret key": the
    /// secret in GitHub had lost the newline between the comment and the key.
    #[test]
    fn a_secret_pasted_as_one_line_still_signs() {
        let (secret, public) = key_files(KeyAlgorithm::SlhDsa);
        let (comment, key) = secret.trim().split_once('\n').unwrap();
        for pasted in [
            format!("{comment} {key}"),
            key.to_string(),
            format!("  {key}  \n"),
            secret.replace('\n', "\r\n"),
            format!("\n{comment}\n\n{key}\n\n"),
        ] {
            assert!(sign_release(&pasted, &public, b"exe", "0.2.0").is_ok(), "{pasted:.40}");
        }
        assert!(sign_release(comment, &public, b"exe", "0.2.0").is_err(), "a comment alone is no key");
    }

    #[test]
    fn the_shipped_key_is_the_one_the_app_builds_in() {
        assert_eq!(SHIPPED_KEY, rustle_engine::update::SIGNING_KEY);
    }
}
