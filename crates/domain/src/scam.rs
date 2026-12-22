//! Signs that a mail may be a scam (phishing), as Rustle's own checks find them.
//! The checks themselves live in `rustle_protocol::scam`; nothing is sent anywhere.

/// One thing about a mail that phishing mail often does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScamSign {
    /// The receiving mail server says the sender's address failed its checks
    /// (DMARC failed, or SPF failed with no DKIM signature that passed).
    SenderNotVerified { domain: String },
    /// The sender's name shows a mail address or a site other than where the mail is from.
    NameShowsOther { shown: String, real: String },
    /// The sender's name is a well-known company, but the address is not the company's.
    NameClaimsBrand { brand: String, real: String },
    /// Such a mail also links to a site that is not that company's.
    LinkOutsideBrand { brand: String, site: String },
    /// The sender's site name uses letters from other alphabets that look like ours.
    LookAlikeSender { domain: String },
    /// A link shows one site and goes to another.
    LinkMismatch { shown: String, site: String },
    /// A link hides its real site behind an `@`.
    HiddenSiteLink { site: String },
    /// A link goes to a bare IP address on the internet instead of a site name.
    IpLink { site: String },
    /// A link's site name uses letters from other alphabets that look like ours.
    LookAlikeLink { site: String },
}

impl ScamSign {
    /// One sentence in plain words.
    pub fn explain(&self) -> String {
        match self {
            ScamSign::SenderNotVerified { domain } => {
                format!("Your mail server could not confirm that this mail really comes from {domain}.")
            }
            ScamSign::NameShowsOther { shown, real } => {
                format!("The sender's name shows {shown}, but the mail comes from {real}.")
            }
            ScamSign::NameClaimsBrand { brand, real } => {
                format!("The sender calls itself {brand}, but the mail comes from {real}.")
            }
            ScamSign::LinkOutsideBrand { brand, site } => {
                format!("A link goes to {site}, which is not {brand}.")
            }
            ScamSign::LookAlikeSender { domain } => {
                format!("The sender's address ({domain}) uses letters that look like normal ones but are not.")
            }
            ScamSign::LinkMismatch { shown, site } => format!("A link shows {shown} but goes to {site}."),
            ScamSign::HiddenSiteLink { site } => format!("A link hides its real site. It goes to {site}."),
            ScamSign::IpLink { site } => format!("A link goes to a number ({site}) instead of a site name."),
            ScamSign::LookAlikeLink { site } => {
                format!("A link goes to {site}, a name with letters that look like normal ones but are not.")
            }
        }
    }

    /// A short fixed name for logs: no addresses, they can be personal.
    pub fn kind(&self) -> &'static str {
        match self {
            ScamSign::SenderNotVerified { .. } => "sender_not_verified",
            ScamSign::NameShowsOther { .. } => "name_shows_other",
            ScamSign::NameClaimsBrand { .. } => "name_claims_brand",
            ScamSign::LinkOutsideBrand { .. } => "link_outside_brand",
            ScamSign::LookAlikeSender { .. } => "look_alike_sender",
            ScamSign::LinkMismatch { .. } => "link_mismatch",
            ScamSign::HiddenSiteLink { .. } => "hidden_site_link",
            ScamSign::IpLink { .. } => "ip_link",
            ScamSign::LookAlikeLink { .. } => "look_alike_link",
        }
    }

    /// True for signs about the sender, false for signs about links.
    pub fn is_about_sender(&self) -> bool {
        matches!(
            self,
            ScamSign::SenderNotVerified { .. }
                | ScamSign::NameShowsOther { .. }
                | ScamSign::NameClaimsBrand { .. }
                | ScamSign::LookAlikeSender { .. }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explanations_name_both_sites() {
        let s = ScamSign::LinkMismatch { shown: "www.bank.example".into(), site: "evil.example".into() };
        assert_eq!(s.explain(), "A link shows www.bank.example but goes to evil.example.");
        assert_eq!(s.kind(), "link_mismatch");
        assert!(!s.is_about_sender());
        assert!(ScamSign::SenderNotVerified { domain: "bank.example".into() }.is_about_sender());
    }
}
