//! Plain words for the sign-in errors of Microsoft and Google.
//!
//! The providers answer with texts like `AADSTS50020: User account ... does
//! not exist in tenant ...`. `explain` recognises the common ones and says what
//! is wrong and what to change where. `browser_errors` lists the errors that
//! only ever show in the browser, where Rustle cannot see them.

use rustle_domain::Provider;

/// What went wrong and how to fix it, for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Help {
    /// One sentence: what is wrong.
    pub what: &'static str,
    /// What to change and where, one step per line.
    pub fix: &'static [&'static str],
}

/// An error page of the provider, and what it means.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserError {
    /// The words to look for on the page.
    pub says: &'static str,
    pub help: Help,
}

const RESTART: &str = "Restart Rustle and sign in again.";

const MS_AUDIENCE: Help = Help {
    what: "The Microsoft app that Rustle signs in with does not allow this kind of account.",
    fix: &[
        "Open entra.microsoft.com → App registrations → your app → Authentication.",
        "Supported account types must be \"Accounts in any organizational directory and personal Microsoft accounts\".",
        "If you can't change it there, make a new registration with that choice and put its Application (client) ID under [microsoft] in oauth_clients.toml.",
        RESTART,
    ],
};

const MS_CLIENT: Help = Help {
    what: "Microsoft does not know the client id that Rustle used, or that app does not allow personal accounts.",
    fix: &[
        "Open oauth_clients.toml and look at client_id under [microsoft].",
        "It must be the Application (client) ID shown at entra.microsoft.com → App registrations → your app. An id of an older or deleted registration gives this error.",
        "On the app's Authentication page, Supported account types must include personal Microsoft accounts.",
        RESTART,
    ],
};

const MS_REDIRECT: Help = Help {
    what: "The Microsoft app does not allow Rustle's return address.",
    fix: &[
        "Open entra.microsoft.com → App registrations → your app → Authentication.",
        "Add a platform: \"Mobile and desktop applications\", with the redirect URI http://localhost",
        "Try to sign in again.",
    ],
};

const MS_PUBLIC_CLIENT: Help = Help {
    what: "The Microsoft app is set up as a web app, and those need a secret. Rustle is a desktop app.",
    fix: &[
        "Open entra.microsoft.com → App registrations → your app → Authentication.",
        "The redirect URI http://localhost must be under \"Mobile and desktop applications\", not under \"Web\".",
        "Set \"Allow public client flows\" to Yes.",
        "Try to sign in again.",
    ],
};

const MS_PERMISSION: Help = Help {
    what: "The Microsoft app is missing a permission that Rustle asks for.",
    fix: &[
        "Open entra.microsoft.com → App registrations → your app → API permissions.",
        "Office 365 Exchange Online (under \"APIs my organization uses\"), delegated: IMAP.AccessAsUser.All and SMTP.Send.",
        "Microsoft Graph, delegated: offline_access, Calendars.ReadWrite and Contacts.ReadWrite.",
        "Sign in again and accept the permissions.",
    ],
};

const MS_ADMIN: Help = Help {
    what: "Your organisation does not let you approve Rustle yourself.",
    fix: &[
        "Ask your IT admin to approve the app (\"admin consent\") or to allow you to use it.",
        "A personal account (outlook.com, hotmail.com) does not need this.",
    ],
};

const MS_MAIL_REFUSED: Help = Help {
    what: "Microsoft let you sign in, but its mail server refused Rustle.",
    fix: &[
        "IMAP is probably switched off for this mailbox.",
        "Outlook.com: open Settings → Mail → Forwarding and IMAP and allow devices and apps to use IMAP.",
        "Work or school account: your IT admin has to allow IMAP for your mailbox.",
        "Then sign in again. It can take a while before Microsoft applies the change.",
    ],
};

const MS_SEND_OFF: Help = Help {
    what: "Microsoft let you sign in, but sending mail (SMTP) is switched off for this mailbox.",
    fix: &[
        "Work or school account: your IT admin has to turn on \"Authenticated SMTP\" for your mailbox.",
        "Personal account (outlook.com, hotmail.com): there is no sure setting for this; ask Microsoft support.",
        "Then try again. It can take a while before Microsoft applies the change.",
    ],
};

const GOOGLE_TEST_USER: Help = Help {
    what: "Your Google address is not on the list of test users of the Google app that Rustle signs in with.",
    fix: &[
        "Open console.cloud.google.com → your project → Google Auth Platform → Audience (older name: OAuth consent screen).",
        "Add your Gmail address under \"Test users\". Or press \"Publish app\" so the app is \"In production\" and anyone can sign in.",
        "Try to sign in again.",
    ],
};

const GOOGLE_CLIENT: Help = Help {
    what: "Google does not know the client id or client secret that Rustle used.",
    fix: &[
        "Open oauth_clients.toml and look at client_id and client_secret under [google].",
        "They must match the client shown at console.cloud.google.com → your project → Google Auth Platform → Clients (older name: Credentials). A deleted client gives this error.",
        RESTART,
    ],
};

const GOOGLE_REDIRECT: Help = Help {
    what: "The Google client is not of the type \"Desktop app\".",
    fix: &[
        "Open console.cloud.google.com → your project → Google Auth Platform → Clients.",
        "Create a client with Application type \"Desktop app\" and put its id and secret under [google] in oauth_clients.toml.",
        RESTART,
    ],
};

const GOOGLE_INTERNAL: Help = Help {
    what: "The Google app only allows accounts of its own organisation.",
    fix: &[
        "Open console.cloud.google.com → your project → Google Auth Platform → Audience.",
        "Set the user type to \"External\".",
        "Try to sign in again.",
    ],
};

const GOOGLE_ADMIN: Help = Help {
    what: "The admin of your Google Workspace does not allow this app.",
    fix: &[
        "Ask your admin to allow Rustle (Admin console → Security → API controls).",
        "A personal Gmail account does not need this.",
    ],
};

const GOOGLE_API_OFF: Help = Help {
    what: "An API that Rustle needs is switched off in your Google project.",
    fix: &[
        "Open console.cloud.google.com → your project → APIs & Services → Library.",
        "Enable the Gmail API, the CalDAV API (calendar) and the People API (contacts).",
        "Wait a minute and sync again. You do not have to sign in again.",
    ],
};

const GOOGLE_SCOPE: Help = Help {
    what: "Rustle did not get all the permissions it asked Google for.",
    fix: &[
        "Sign in to this account again.",
        "On Google's permission page, tick every box: mail, calendar and contacts.",
        "If a box is missing: console.cloud.google.com → your project → Google Auth Platform → Data Access must list the scopes from docs/oauth-setup.md.",
    ],
};

const GOOGLE_MAIL_REFUSED: Help = Help {
    what: "Google let you sign in, but its mail server refused Rustle.",
    fix: &[
        "Sign in again and tick the box for Gmail on Google's permission page.",
        "Work or school account: your admin has to allow IMAP.",
    ],
};

const CANCELLED: Help = Help {
    what: "The sign-in was stopped before it was finished, or the permission was not given.",
    fix: &["Try again and press Accept (Microsoft) or Allow (Google) on the last page."],
};

const TIMED_OUT: Help = Help {
    what: "Rustle waited five minutes and the browser never came back with a sign-in.",
    fix: &[
        "If the browser showed an error page, open \"The browser shows an error?\" below and look it up.",
        "Otherwise try again and finish the sign-in in the browser.",
    ],
};

const GRAPH_SCOPE: Help = Help {
    what: "Microsoft did not give Rustle permission for the calendar or the contacts.",
    fix: &[
        "Sign in to this account again and accept the permissions.",
        "If that does not help: entra.microsoft.com → App registrations → your app → API permissions must list Calendars.ReadWrite and Contacts.ReadWrite (Microsoft Graph, delegated).",
    ],
};

/// The first `AADSTS` number in the text, like `50020`.
fn aadsts_code(text: &str) -> Option<u32> {
    let at = text.find("aadsts")? + "aadsts".len();
    let digits: String = text[at..].chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

fn explain_microsoft(t: &str) -> Option<Help> {
    let has = |words: &[&str]| words.iter().any(|w| t.contains(w));
    match aadsts_code(t) {
        Some(50020 | 50194 | 9002346 | 9002331 | 500200 | 16000 | 90072) => return Some(MS_AUDIENCE),
        Some(700016 | 90002) => return Some(MS_CLIENT),
        Some(50011 | 500113 | 500112) => return Some(MS_REDIRECT),
        Some(7000218 | 7000215) => return Some(MS_PUBLIC_CLIENT),
        Some(70011 | 650053 | 65005) => return Some(MS_PERMISSION),
        Some(90094 | 65001 | 53003 | 50105 | 90093) => return Some(MS_ADMIN),
        Some(65004) => return Some(CANCELLED),
        _ => {}
    }
    // The mail server's words, when IMAP worked and only sending is off.
    if has(&["smtpclientauthentication is disabled"]) {
        Some(MS_SEND_OFF)
    } else if has(&["does not exist in tenant", "doesn't exist in tenant", "not configured as a multi-tenant"]) {
        Some(MS_AUDIENCE)
    } else if has(&["not enabled for consumers", "was not found in the directory", "unauthorized_client"]) {
        Some(MS_CLIENT)
    } else if has(&["redirect uri", "redirect_uri", "reply url", "reply address"]) {
        Some(MS_REDIRECT)
    } else if has(&["client_assertion", "client_secret"]) {
        Some(MS_PUBLIC_CLIENT)
    } else if has(&["invalid_scope"]) {
        Some(MS_PERMISSION)
    } else if has(&["admin consent", "admin approval", "consent_required"]) {
        Some(MS_ADMIN)
    } else if has(&["graph said 403"]) {
        Some(GRAPH_SCOPE)
    } else {
        None
    }
}

fn explain_google(t: &str) -> Option<Help> {
    let has = |words: &[&str]| words.iter().any(|w| t.contains(w));
    if has(&["api is switched off", "service_disabled", "accessnotconfigured", "has not been used in project"]) {
        Some(GOOGLE_API_OFF)
    } else if has(&[
        "permission is missing",
        "scope_insufficient",
        "insufficientpermissions",
        "insufficient authentication scopes",
        "invalid_scope",
    ]) {
        Some(GOOGLE_SCOPE)
    } else if has(&["has not completed the google verification", "verification process", "test user"]) {
        Some(GOOGLE_TEST_USER)
    } else if has(&["invalid_client", "deleted_client", "client was not found", "unauthorized_client"]) {
        Some(GOOGLE_CLIENT)
    } else if has(&["redirect_uri_mismatch"]) {
        Some(GOOGLE_REDIRECT)
    } else if has(&["org_internal"]) {
        Some(GOOGLE_INTERNAL)
    } else if has(&["admin_policy_enforced"]) {
        Some(GOOGLE_ADMIN)
    } else {
        None
    }
}

/// Is this text about Microsoft or Google? `hint` is the account's provider, when known.
fn provider_of(t: &str, hint: Option<Provider>) -> Option<Provider> {
    if t.contains("aadsts") || t.contains("microsoft") {
        Some(Provider::Microsoft)
    } else if t.contains("google") {
        Some(Provider::Gmail)
    } else {
        hint.filter(|p| matches!(p, Provider::Microsoft | Provider::Gmail))
    }
}

/// Plain words for a sign-in or permission error, when Rustle knows it.
/// `raw` is the error as the provider or Rustle worded it.
pub fn explain(raw: &str, hint: Option<Provider>) -> Option<Help> {
    let t = raw.to_lowercase();
    let provider = provider_of(&t, hint)?;
    let specific = match provider {
        Provider::Microsoft => explain_microsoft(&t),
        _ => explain_google(&t),
    };
    if specific.is_some() {
        return specific;
    }
    if t.contains("sign-in timed out") {
        Some(TIMED_OUT)
    } else if t.contains("access_denied") || t.contains("closed the sign-in page") {
        Some(CANCELLED)
    } else if t.contains("sign-in rejected") {
        // The browser part worked; the mail server said no to the token.
        Some(if provider == Provider::Microsoft { MS_MAIL_REFUSED } else { GOOGLE_MAIL_REFUSED })
    } else {
        None
    }
}

/// The error pages that stay in the browser: Rustle never hears about them
/// and keeps waiting. Shown in the sign-in dialog so the user can look them up.
pub fn browser_errors(provider: Provider) -> &'static [BrowserError] {
    const MICROSOFT: &[BrowserError] = &[
        BrowserError { says: "\"Selected user account does not exist in tenant…\" (AADSTS50020)", help: MS_AUDIENCE },
        BrowserError {
            says: "\"The client does not exist or is not enabled for consumers\" or \"Application … was not found in the directory\" (AADSTS700016)",
            help: MS_CLIENT,
        },
        BrowserError { says: "\"The redirect URI … does not match\" (AADSTS50011)", help: MS_REDIRECT },
        BrowserError { says: "\"Need admin approval\"", help: MS_ADMIN },
    ];
    const GOOGLE: &[BrowserError] = &[
        BrowserError {
            says: "\"Access blocked: … has not completed the Google verification process\" (Error 403: access_denied)",
            help: GOOGLE_TEST_USER,
        },
        BrowserError {
            says: "\"The OAuth client was not found\" (Error 401: invalid_client) or \"deleted_client\"",
            help: GOOGLE_CLIENT,
        },
        BrowserError { says: "\"Error 400: redirect_uri_mismatch\"", help: GOOGLE_REDIRECT },
        BrowserError { says: "\"Error 403: org_internal\"", help: GOOGLE_INTERNAL },
        BrowserError { says: "\"Error 400: admin_policy_enforced\"", help: GOOGLE_ADMIN },
    ];
    match provider {
        Provider::Microsoft => MICROSOFT,
        Provider::Gmail => GOOGLE,
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// IMAP worked and the SMTP check was refused: the advice must be about sending.
    #[test]
    fn smtp_switched_off_is_not_blamed_on_imap() {
        let raw = "sign-in rejected: login failed: permanent error (535): 5.7.139 Authentication unsuccessful, \
                   SmtpClientAuthentication is disabled for the Mailbox. Visit https://aka.ms/smtp_auth_disabled";
        let help = explain(raw, Some(Provider::Microsoft)).expect("known error");
        assert!(help.what.contains("SMTP"), "{}", help.what);
        assert!(!help.fix.join(" ").contains("IMAP is probably"), "{:?}", help.fix);
    }

    /// The error Jeroen got: the app registration only allowed work accounts.
    #[test]
    fn the_tenant_error_says_which_setting_to_change() {
        let raw = "sign-in was refused: invalid_request AADSTS50020: User account 'someone@outlook.com' from identity \
                   provider 'live.com' does not exist in tenant 'Microsoft Services' and cannot access the application \
                   '00000000-0000-0000-0000-000000000000'(Rustle) in that tenant.";
        let help = explain(raw, None).expect("known error");
        assert_eq!(help, MS_AUDIENCE);
        let fix = help.fix.join(" ");
        assert!(fix.contains("Supported account types"), "{fix}");
        assert!(fix.contains("personal Microsoft accounts"), "{fix}");
        assert!(fix.contains("entra.microsoft.com"), "says where: {fix}");
        assert!(!help.what.contains("AADSTS"), "plain words, no codes");
    }

    #[test]
    fn microsoft_errors_are_known_by_code_and_by_words() {
        for (raw, want) in [
            ("AADSTS700016: Application with identifier 'x' was not found in the directory 'y'.", MS_CLIENT),
            ("unauthorized_client: The client does not exist or is not enabled for consumers.", MS_CLIENT),
            (
                "AADSTS50011: The redirect URI 'http://localhost:1234' does not match the redirect URIs configured",
                MS_REDIRECT,
            ),
            (
                "AADSTS7000218: The request body must contain the following parameter: 'client_assertion' or 'client_secret'.",
                MS_PUBLIC_CLIENT,
            ),
            ("AADSTS70011: The provided value for the input parameter 'scope' is not valid.", MS_PERMISSION),
            ("AADSTS90094: Admin consent is required for the permissions requested by this application.", MS_ADMIN),
            ("AADSTS53003: Access has been blocked by Conditional Access policies.", MS_ADMIN),
            ("access_denied AADSTS65004: User declined to consent to access the app.", CANCELLED),
            ("AADSTS50194: Application 'x' is not configured as a multi-tenant application.", MS_AUDIENCE),
            ("aadsts50020 in lower case", MS_AUDIENCE),
        ] {
            assert_eq!(explain(raw, Some(Provider::Microsoft)), Some(want), "{raw}");
        }
        // A Microsoft code is known without being told the provider.
        assert_eq!(explain("AADSTS50011: no", None), Some(MS_REDIRECT));
        assert_eq!(explain("AADSTS50011: no", Some(Provider::Gmail)), Some(MS_REDIRECT));
        // Words alone need to know the provider.
        assert_eq!(explain("invalid_scope: nope", Some(Provider::Microsoft)), Some(MS_PERMISSION));
        assert_eq!(explain("invalid_scope: nope", None), None);
    }

    #[test]
    fn google_errors_are_known() {
        let g = Some(Provider::Gmail);
        for (raw, want) in [
            (
                "token request failed: Server returned error response: invalid_client: The OAuth client was not found.",
                GOOGLE_CLIENT,
            ),
            ("token request failed: deleted_client", GOOGLE_CLIENT),
            ("Error 400: redirect_uri_mismatch", GOOGLE_REDIRECT),
            ("Error 403: org_internal", GOOGLE_INTERNAL),
            ("admin_policy_enforced", GOOGLE_ADMIN),
            ("Access blocked: Rustle has not completed the Google verification process", GOOGLE_TEST_USER),
            ("login failed: Google contacts said 403: the API is switched off", GOOGLE_API_OFF),
            ("People API has not been used in project 123 before or it is disabled", GOOGLE_API_OFF),
            ("login failed: calendar server said 403: a permission is missing", GOOGLE_SCOPE),
            ("Request had insufficient authentication scopes.", GOOGLE_SCOPE),
        ] {
            assert_eq!(explain(raw, g), Some(want), "{raw}");
        }
        assert_eq!(explain("sign-in was refused: access_denied", g), Some(CANCELLED));
    }

    #[test]
    fn a_refusal_by_the_mail_server_after_a_good_sign_in_points_at_imap() {
        let raw = "sign-in rejected: login failed: AUTHENTICATE failed.";
        assert_eq!(explain(raw, Some(Provider::Microsoft)), Some(MS_MAIL_REFUSED));
        assert_eq!(explain(raw, Some(Provider::Gmail)), Some(GOOGLE_MAIL_REFUSED));
        assert!(MS_MAIL_REFUSED.fix.join(" ").contains("IMAP"));
    }

    #[test]
    fn a_time_out_points_at_the_browser_list() {
        let help = explain("sign-in timed out", Some(Provider::Microsoft)).unwrap();
        assert!(help.fix[0].contains("The browser shows an error?"));
    }

    #[test]
    fn unknown_errors_and_other_providers_get_no_made_up_advice() {
        assert_eq!(explain("connection reset by peer", Some(Provider::Microsoft)), None);
        assert_eq!(explain("token request failed: 503", Some(Provider::Gmail)), None);
        // A password account: a refused login is just a wrong password.
        assert_eq!(explain("sign-in rejected: login failed: bad password", Some(Provider::Custom)), None);
        assert_eq!(explain("sign-in rejected: login failed: bad password", None), None);
        assert_eq!(explain("sign-in timed out", None), None);
    }

    #[test]
    fn every_explanation_is_short_plain_and_says_where() {
        let all = [
            MS_AUDIENCE,
            MS_CLIENT,
            MS_REDIRECT,
            MS_PUBLIC_CLIENT,
            MS_PERMISSION,
            MS_ADMIN,
            MS_MAIL_REFUSED,
            GOOGLE_TEST_USER,
            GOOGLE_CLIENT,
            GOOGLE_REDIRECT,
            GOOGLE_INTERNAL,
            GOOGLE_ADMIN,
            GOOGLE_API_OFF,
            GOOGLE_SCOPE,
            GOOGLE_MAIL_REFUSED,
            CANCELLED,
            TIMED_OUT,
            GRAPH_SCOPE,
        ];
        for h in all {
            assert!(h.what.len() <= 120, "one short sentence: {}", h.what);
            assert!(!h.fix.is_empty() && h.fix.len() <= 4, "{}", h.what);
            for word in ["AADSTS", "tenant", "OAuth2", "signInAudience"] {
                assert!(!h.what.contains(word), "{word} in: {}", h.what);
            }
        }
    }

    #[test]
    fn the_browser_list_covers_both_providers_and_nothing_else() {
        let ms = browser_errors(Provider::Microsoft);
        assert!(ms.iter().any(|e| e.says.contains("AADSTS50020") && e.help == MS_AUDIENCE));
        let google = browser_errors(Provider::Gmail);
        assert!(google.iter().any(|e| e.says.contains("verification process") && e.help == GOOGLE_TEST_USER));
        assert!(browser_errors(Provider::Custom).is_empty());
    }
}
