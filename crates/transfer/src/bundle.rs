//! What moves to the phone. Passwords and tokens are wiped from memory after use and never
//! show up in `Debug` output or in an error.

use rustle_domain::{AccountConfig, Address, Secret};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::TransferError;

/// The form of the data. A newer number is refused by an older Rustle.
const VERSION: u32 = 1;

/// More accounts than anybody has.
pub const MAX_ACCOUNTS: usize = 100;

/// Biggest transfer: a hundred accounts with long signatures fit.
pub(crate) const MAX_BYTES: usize = 4 * 1024 * 1024;

/// The size is rounded up to this, so it does not give away how long a password is.
const PAD_TO: usize = 4096;

/// Everything that moves in one go.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bundle {
    /// In the order of the folder list on the computer.
    pub accounts: Vec<MovedAccount>,
    /// The user's own Google sign-in ids. A moved Gmail sign-in only works with these.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub google: Option<MovedClient>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub microsoft: Option<MovedClient>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovedAccount {
    pub config: AccountConfig,
    #[serde(default)]
    pub signature: String,
    #[serde(default)]
    pub aliases: Vec<Address>,
    /// The name of the account's colour.
    #[serde(default)]
    pub colour: Option<String>,
    /// `None`: the user left the passwords out, or the computer has none for this account.
    #[serde(default)]
    pub secret: Option<MovedSecret>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MovedSecret {
    Password(#[serde(with = "secret_text")] Secret),
    RefreshToken(#[serde(with = "secret_text")] Secret),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovedClient {
    pub client_id: String,
    #[serde(default, with = "optional_secret", skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<Secret>,
}

mod secret_text {
    use rustle_domain::Secret;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(secret: &Secret, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(secret.expose())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Secret, D::Error> {
        String::deserialize(d).map(Secret::new)
    }
}

mod optional_secret {
    use rustle_domain::Secret;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(secret: &Option<Secret>, s: S) -> Result<S::Ok, S::Error> {
        match secret {
            Some(secret) => s.serialize_some(secret.expose()),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Secret>, D::Error> {
        Option::<String>::deserialize(d).map(|s| s.map(Secret::new))
    }
}

#[derive(Serialize)]
struct Outgoing<'a> {
    version: u32,
    #[serde(flatten)]
    bundle: &'a Bundle,
}

#[derive(Deserialize)]
struct Version {
    version: u32,
}

/// Counts what serde writes, so the real buffer is made once at its full size: a buffer that
/// grows leaves copies of the passwords behind in memory.
struct Count(usize);

impl std::io::Write for Count {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Bundle {
    pub(crate) fn to_bytes(&self) -> Result<Zeroizing<Vec<u8>>, TransferError> {
        if self.accounts.len() > MAX_ACCOUNTS {
            return Err(TransferError::TooBig);
        }
        let outgoing = Outgoing { version: VERSION, bundle: self };
        let mut count = Count(0);
        serde_json::to_writer(&mut count, &outgoing).map_err(|_| TransferError::TooBig)?;
        let size = count.0.next_multiple_of(PAD_TO);
        if size > MAX_BYTES {
            return Err(TransferError::TooBig);
        }
        let mut bytes = Zeroizing::new(Vec::with_capacity(size));
        serde_json::to_writer(&mut *bytes, &outgoing).map_err(|_| TransferError::TooBig)?;
        // Spaces after the end mean nothing in JSON.
        bytes.resize(size, b' ');
        Ok(bytes)
    }

    /// The reason of a failure is dropped on purpose: serde's own text can quote a password.
    pub(crate) fn from_bytes(bytes: &[u8]) -> Result<Self, TransferError> {
        let Version { version } = serde_json::from_slice(bytes).map_err(|_| TransferError::Lost)?;
        if version > VERSION {
            return Err(TransferError::Newer);
        }
        let bundle: Self = serde_json::from_slice(bytes).map_err(|_| TransferError::Lost)?;
        if bundle.accounts.len() > MAX_ACCOUNTS {
            return Err(TransferError::TooBig);
        }
        Ok(bundle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_newer_form_is_refused_and_unknown_fields_are_not() {
        let newer = br#"{"version":2,"accounts":"something else"}"#;
        assert_eq!(Bundle::from_bytes(newer), Err(TransferError::Newer));
        let more = br#"{"version":1,"accounts":[],"calendars":[1,2]}   "#;
        assert_eq!(Bundle::from_bytes(more), Ok(Bundle::default()));
        assert_eq!(Bundle::from_bytes(b"{"), Err(TransferError::Lost));
    }

    #[test]
    fn the_size_does_not_show_the_length_of_a_password() {
        let with = |secret: &str| Bundle {
            microsoft: Some(MovedClient { client_id: "id".into(), client_secret: Some(Secret::new(secret)) }),
            ..Default::default()
        };
        let (short, long) = (with("abc").to_bytes().unwrap(), with(&"x".repeat(200)).to_bytes().unwrap());
        assert_eq!(short.len(), long.len());
        assert_eq!(Bundle::from_bytes(&short).unwrap(), with("abc"));
    }

    #[test]
    fn debug_shows_no_secret() {
        let client = MovedClient { client_id: "id".into(), client_secret: Some(Secret::new("client-hush")) };
        let text = format!("{client:?} {:?}", MovedSecret::Password(Secret::new("mail-hush")));
        assert!(!text.contains("hush"), "the debug text shows a secret");
    }
}
