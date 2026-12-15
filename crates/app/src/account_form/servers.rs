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
    let imap_port = parse_port(&v.imap_port, "IMAP")?;
    let smtp_port = parse_port(&v.smtp_port, "SMTP")?;
    if imap_port == 143 {
        return Err("Rustle needs IMAP over SSL. Use port 993.".into());
    }
    let smtp_security = if smtp_port == 465 { Security::Tls } else { Security::StartTls };
    Ok((
        ServerConfig { host: v.imap_host.trim().to_string(), port: imap_port, security: Security::Tls },
        ServerConfig { host: v.smtp_host.trim().to_string(), port: smtp_port, security: smtp_security },
    ))
}
