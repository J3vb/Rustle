//! The incoming and outgoing servers typed in the account form.

use rustle_domain::{Security, ServerConfig};

use super::Values;

fn parse_port(text: &str, what: &str) -> Result<u16, String> {
    match text.trim().parse::<u16>() {
        Ok(p) if p > 0 => Ok(p),
        _ => Err(format!("{what} port must be a number like 993.")),
    }
}

/// The incoming and outgoing server typed in the form. IMAP always goes over SSL;
/// SMTP over SSL on port 465 and with STARTTLS on the others.
pub fn custom_servers(v: &Values) -> Result<(ServerConfig, ServerConfig), String> {
    edited_servers(v, None)
}

/// Match the cache reset in Store::set_servers_with, including host case folding.
pub fn resets_mail(old: &ServerConfig, new: &ServerConfig) -> bool {
    !old.host.eq_ignore_ascii_case(&new.host) || old.port != new.port || old.security != new.security
}

/// Preserve an explicit security mode on a port the user did not change.
pub fn edited_servers(
    v: &Values,
    current: Option<&rustle_domain::AccountConfig>,
) -> Result<(ServerConfig, ServerConfig), String> {
    let imap_port = parse_port(&v.imap_port, "IMAP")?;
    let smtp_port = parse_port(&v.smtp_port, "SMTP")?;
    let imap_security = match current {
        Some(c) if c.imap.port == imap_port => c.imap.security,
        _ if imap_port == 143 => return Err("Rustle needs IMAP over SSL. Use port 993.".into()),
        _ => Security::Tls,
    };
    let smtp_security = match current {
        Some(c) if c.smtp.port == smtp_port => c.smtp.security,
        _ if smtp_port == 465 => Security::Tls,
        _ => Security::StartTls,
    };
    Ok((
        ServerConfig { host: v.imap_host.trim().to_string(), port: imap_port, security: imap_security },
        ServerConfig { host: v.smtp_host.trim().to_string(), port: smtp_port, security: smtp_security },
    ))
}
