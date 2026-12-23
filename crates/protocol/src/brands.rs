//! Names that scam mail often borrows: a sender calling itself "LastPass" or "bpost
//! Service" from an address that is not that company's.

use crate::safelink;

/// Each company with the sites its own mail comes from. Names are lower case without
/// spaces or signs. A missing site means a false alarm on real mail, so where a company
/// publishes its list, all of it is here:
/// KBC: kbc.be/retail/en/info/secure4u/Authentieke_e-mails.html
/// Meta: meta.com/help/policies/safety/avoid-scammers
/// DHL: dhl.com/be-nl/home/footer/fraud-awareness.html
const BRANDS: &[(&[&str], &[&str])] = &[
    (&["lastpass"], &["lastpass.com", "logmein.com", "goto.com"]),
    (&["bitwarden"], &["bitwarden.com"]),
    (&["1password"], &["1password.com", "1password.eu"]),
    (&["paypal"], &["paypal.com", "paypal.be", "paypal.nl", "paypal.fr", "paypal.de", "paypal.co.uk"]),
    (
        &["microsoft", "microsoft365", "office365"],
        &["microsoft.com", "microsoftonline.com", "office.com", "microsoftemail.com"],
    ),
    (&["apple", "appleid", "icloud"], &["apple.com"]),
    (&["google"], &["google.com"]),
    (
        &["amazon", "amazonprime"],
        &["amazon.com", "amazon.com.be", "amazon.nl", "amazon.de", "amazon.fr", "amazon.co.uk"],
    ),
    (&["netflix"], &["netflix.com"]),
    (
        &["facebook", "meta"],
        &["facebook.com", "facebookmail.com", "fb.com", "meta.com", "metamail.com", "instagram.com"],
    ),
    (&["instagram"], &["instagram.com", "facebookmail.com", "facebook.com", "fb.com", "meta.com", "metamail.com"]),
    (&["linkedin"], &["linkedin.com"]),
    (&["dropbox"], &["dropbox.com", "dropboxmail.com"]),
    (&["docusign"], &["docusign.com", "docusign.net"]),
    (&["coinbase"], &["coinbase.com"]),
    (&["binance"], &["binance.com"]),
    (
        &["dhl", "dhlexpress", "dhlparcel"],
        &[
            "dhl.com",
            "dhl-news.com",
            "dpdhl.com",
            "dhl.be",
            "dhl.nl",
            "dhl.de",
            "dhl.fr",
            "dhl.ae",
            "dhlparcel.be",
            "dhlparcel.nl",
            "dhlecommerce.nl",
        ],
    ),
    (&["bpost"], &["bpost.be", "bpost.group"]),
    (&["postnl"], &["postnl.nl", "postnl.be", "postnl.com"]),
    (&["fedex"], &["fedex.com"]),
    (&["kbc"], &["kbc.be", "kbc.com", "kbcbrussels.be", "kbcmail.be", "mail-kbc.be", "kbcam.be"]),
    (&["belfius"], &["belfius.be"]),
    (&["argenta"], &["argenta.be", "argenta.nl"]),
    // ING has one name in many countries. A short one: see `false_claim`.
    (
        &["ing", "ingbank", "ingbelgium"],
        &[
            "ing.be",
            "ing.com",
            "ing.nl",
            "ing.de",
            "ing.lu",
            "ing.fr",
            "ing.es",
            "ing.it",
            "ing.pl",
            "ingbank.pl",
            "ing.ro",
            "ing.com.au",
            "ing.com.tr",
        ],
    ),
    (&["crelan"], &["crelan.be"]),
    // Card Stop, the number that blocks bank cards, is run by Worldline.
    (&["cardstop"], &["cardstop.be", "worldline.com"]),
    (&["bnpparibasfortis"], &["bnpparibasfortis.be", "bnpparibasfortis.com"]),
    (&["itsme"], &["itsme.be", "itsme-id.com"]),
    (&["proximus"], &["proximus.be", "proximus.com"]),
    (&["telenet"], &["telenet.be"]),
];

/// Words a company adds to its sender name. A name with any other word ("Apple Janssens",
/// "Google Developers Gent") is not taken as the company itself.
const COMPANY_WORDS: &[&str] = &[
    "the",
    "team",
    "support",
    "security",
    "secure",
    "service",
    "services",
    "account",
    "accounts",
    "alert",
    "alerts",
    "notification",
    "notifications",
    "notice",
    "billing",
    "payment",
    "payments",
    "no",
    "not",
    "reply",
    "noreply",
    "donotreply",
    "customer",
    "care",
    "help",
    "helpdesk",
    "center",
    "centre",
    "info",
    "mail",
    "online",
    "id",
    "klantendienst",
    "klantenservice",
    "beveiliging",
    "veiligheid",
    "client",
    "clientele",
    "clientèle",
    "sécurité",
    "belgium",
    "belgie",
    "belgië",
    "belgique",
];

/// Words that only some trades add behind their name, each with the companies (by their
/// first name in [`BRANDS`]) of that trade. "KBC Bank" is KBC, "Apple Bank" is not Apple.
const TRADE_WORDS: &[(&[&str], &[&str])] = &[
    (&["bank", "banque"], &["ing", "kbc", "belfius", "argenta", "crelan", "bnpparibasfortis"]),
    (&["pakket", "pakje", "parcel", "colis"], &["bpost", "postnl", "dhl", "fedex"]),
];

/// Services that give people a private forwarding address and keep the company's name.
const RELAYS: &[&str] = &["privaterelay.appleid.com", "mozmail.com", "duck.com"];

/// A company a sender's name claims to be while the address is not one of its own.
pub(crate) struct Claim {
    /// The company as the sender wrote it, without the extra words.
    pub name: String,
    sites: &'static [&'static str],
}

impl Claim {
    /// True when `site` belongs to the company.
    pub fn owns(&self, site: &str) -> bool {
        self.sites.iter().any(|own| safelink::same_site(own, site))
    }
}

/// The company the sender's name claims, when the mail comes from somewhere else.
pub(crate) fn false_claim(name: &str, domain: &str) -> Option<Claim> {
    if RELAYS.iter().any(|relay| domain.eq_ignore_ascii_case(relay)) {
        return None;
    }
    let clean: String = name.chars().filter(|c| !safelink::is_invisible(*c)).collect();
    let words: Vec<&str> = clean.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let own: Vec<&str> =
        words.iter().copied().filter(|w| !COMPANY_WORDS.contains(&w.to_lowercase().as_str())).collect();
    let (own, sites) = company(&own).or_else(|| {
        TRADE_WORDS.iter().find_map(|(extra, firsts)| {
            let rest: Vec<&str> = own.iter().copied().filter(|w| !extra.contains(&w.to_lowercase().as_str())).collect();
            company(&rest).filter(|_| brand(&rest).is_some_and(|(names, _)| firsts.contains(&names[0])))
        })
    })?;
    // "Ing" on its own is a person (Inge, Ingrid). The bank writes its name in capitals.
    if words.len() == 1 && words[0].eq_ignore_ascii_case("ing") && words[0].chars().any(char::is_lowercase) {
        return None;
    }
    let claim = Claim { name: own.join(" "), sites };
    (!claim.owns(domain)).then_some(claim)
}

/// The company that `words` together name, as a whole.
fn brand(words: &[&str]) -> Option<&'static (&'static [&'static str], &'static [&'static str])> {
    let joined: String = words.concat().to_lowercase().chars().map(plain_letter).collect();
    BRANDS.iter().find(|(names, _)| names.contains(&joined.as_str()))
}

fn company<'a>(words: &[&'a str]) -> Option<(Vec<&'a str>, &'static [&'static str])> {
    brand(words).map(|(_, sites)| (words.to_vec(), *sites))
}

/// Cyrillic and Greek letters that look like ours, as ours.
fn plain_letter(c: char) -> char {
    match c {
        'а' | 'α' => 'a',
        'е' => 'e',
        'о' | 'ο' => 'o',
        'р' | 'ρ' => 'p',
        'с' => 'c',
        'у' => 'y',
        'х' => 'x',
        'і' | 'ι' => 'i',
        'ѕ' => 's',
        'ӏ' => 'l',
        'к' | 'κ' => 'k',
        _ => c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claimed(name: &str, domain: &str) -> Option<String> {
        false_claim(name, domain).map(|c| c.name)
    }

    #[test]
    fn a_company_name_from_another_address_is_a_false_claim() {
        for (name, want) in [
            ("LastPass", "LastPass"),
            ("LastPass●●●", "LastPass"),
            ("The Last Pass Team", "Last Pass"),
            ("Last\u{200B}Pass Security", "LastPass"),
            ("PayPal - Service", "PayPal"),
            ("bpost klantendienst", "bpost"),
            ("BNP Paribas Fortis", "BNP Paribas Fortis"),
        ] {
            assert_eq!(claimed(name, "free.example").as_deref(), Some(want), "{name}");
        }
        // Cyrillic а in "PayPal".
        assert!(claimed("P\u{430}yPal", "free.example").is_some());
    }

    #[test]
    fn the_companys_own_mail_and_ordinary_names_are_left_alone() {
        for (name, domain) in [
            ("LastPass", "lastpass.com"),
            ("Apple", "email.apple.com"),
            ("Amazon", "amazon.com.be"),
            ("Instagram", "mail.instagram.com"),
            ("KBC", "kbcmail.be"),
            ("KBC", "mail-kbc.be"),
            ("KBC", "mm.kbcam.be"),
            ("Meta", "global.metamail.com"),
            ("Facebook", "business.fb.com"),
            ("DHL", "dhl-news.com"),
            ("DHL Express", "dpdhl.com"),
            ("DHL", "dhl.fr"),
            ("Apple Janssens", "gmail.com"),
            ("Google Developers Gent", "gmail.com"),
            ("Microsoft Outlook", "contoso.example"),
            ("Jan de Vries", "telenet.be"),
            ("Support", "example.org"),
            ("LastPass", "privaterelay.appleid.com"),
            ("", "free.example"),
        ] {
            assert_eq!(claimed(name, domain), None, "{name} from {domain}");
        }
    }

    #[test]
    fn belgian_banks_and_card_stop_are_known() {
        for name in ["ING", "ING Belgium", "ING Bank", "ING België", "Crelan", "Card Stop", "Crelan Bank"] {
            assert!(claimed(name, "free.example").is_some(), "{name}");
        }
        for (name, domain) in [
            ("ING", "ing.be"),
            ("ING Belgium", "mail.ing.be"),
            ("ING", "ing.com"),
            ("ING Bank", "ing.nl"),
            ("Crelan", "crelan.be"),
            ("Card Stop", "cardstop.be"),
            ("Card Stop", "worldline.com"),
            ("Argenta", "argenta.nl"),
            // "ing" as a title or a part of a name is no bank.
            ("ing. Jan Peeters", "gmail.com"),
            ("Ing", "gmail.com"),
            ("Ing Peeters", "gmail.com"),
            ("Ing Service Bvba", "telenet.be"),
            ("Ingrid", "telenet.be"),
        ] {
            assert_eq!(claimed(name, domain), None, "{name} from {domain}");
        }
    }

    #[test]
    fn a_company_with_its_country_or_trade_behind_it_is_still_the_company() {
        for (name, want) in [
            ("KBC Bank", "KBC"),
            ("Belfius Bank", "Belfius"),
            ("Banque Belfius", "Belfius"),
            ("bpost België", "bpost"),
            ("bpost Belgie\u{308}", "bpost"),
            ("bpost Belgique", "bpost"),
            ("bpost pakket", "bpost"),
            ("PayPal Belgium", "PayPal"),
        ] {
            assert_eq!(claimed(name, "free.example").as_deref(), Some(want), "{name}");
        }
        for (name, domain) in [
            ("KBC Bank", "kbc.be"),
            ("bpost België", "bpost.be"),
            ("PayPal Belgium", "paypal.be"),
            // Banks and shops of their own, not the company with that name.
            ("Apple Bank", "applebank.example"),
            ("Meta Bank", "metabank.example"),
            ("PostNL Bank", "gmail.com"),
            ("KBC Pakket", "gmail.com"),
        ] {
            assert_eq!(claimed(name, domain), None, "{name} from {domain}");
        }
    }
}
