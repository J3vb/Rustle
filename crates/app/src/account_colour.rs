//! The colour of each mail account: the ten to choose from, and which one an account has.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountColour {
    Amber,
    Orange,
    Red,
    Pink,
    Purple,
    Blue,
    Sky,
    Teal,
    Green,
    Grey,
}

impl AccountColour {
    pub const ALL: [Self; 10] = [
        Self::Amber,
        Self::Orange,
        Self::Red,
        Self::Pink,
        Self::Purple,
        Self::Blue,
        Self::Sky,
        Self::Teal,
        Self::Green,
        Self::Grey,
    ];

    /// Its name on screen, for screen readers, and in the store.
    pub fn name(self) -> &'static str {
        match self {
            Self::Amber => "Amber",
            Self::Orange => "Orange",
            Self::Red => "Red",
            Self::Pink => "Pink",
            Self::Purple => "Purple",
            Self::Blue => "Blue",
            Self::Sky => "Sky",
            Self::Teal => "Teal",
            Self::Green => "Green",
            Self::Grey => "Grey",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.name() == name)
    }

    /// The colour an account has until one is chosen. `older` is the number of
    /// accounts added before it, so it keeps its colour when accounts are reordered.
    pub fn standard(older: usize) -> Self {
        const ORDER: [AccountColour; 6] = [
            AccountColour::Amber,
            AccountColour::Blue,
            AccountColour::Teal,
            AccountColour::Purple,
            AccountColour::Red,
            AccountColour::Green,
        ];
        ORDER[older % ORDER.len()]
    }
}

/// The colours chosen by the user, per mail address. Kept by name, so a name this
/// version does not know only loses that one choice.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AccountColours(BTreeMap<String, String>);

impl AccountColours {
    /// The colour of the account with this address: the chosen one, or its standard one.
    pub fn of(&self, email: &str, older: usize) -> AccountColour {
        self.0.get(email).and_then(|n| AccountColour::named(n)).unwrap_or_else(|| AccountColour::standard(older))
    }

    /// True when this changed what is kept.
    pub fn choose(&mut self, email: &str, colour: AccountColour) -> bool {
        self.0.insert(email.to_string(), colour.name().to_string()).as_deref() != Some(colour.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chosen_colour_wins_and_an_unknown_name_falls_back() {
        let mut colours = AccountColours::default();
        assert_eq!(colours.of("a@example.com", 1), AccountColour::Blue);
        assert!(colours.choose("a@example.com", AccountColour::Pink));
        assert!(!colours.choose("a@example.com", AccountColour::Pink), "no change the second time");
        assert_eq!(colours.of("a@example.com", 1), AccountColour::Pink);
        let newer: AccountColours = serde_json::from_str(r#"{"a@example.com":"Gold"}"#).unwrap();
        assert_eq!(newer.of("a@example.com", 0), AccountColour::Amber);
    }

    #[test]
    fn every_colour_is_found_by_its_name() {
        for colour in AccountColour::ALL {
            assert_eq!(AccountColour::named(colour.name()), Some(colour));
        }
    }
}
