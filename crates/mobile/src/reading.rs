//! Opening one mail: its page for the web view, its files and its pictures. The web
//! view never goes to the network; the engine fetches pictures and this hands them out.

use std::collections::HashMap;
use std::path::Path;
use std::sync::PoisonError;

use rustle_domain::{FolderRole, MessageId, MessageSummary, ScamSign, safe_image_mime};
use rustle_engine::Command;
use rustle_protocol::mime::{OpenedMail, attachment_bytes, open_mail};
use rustle_protocol::original::{normalized_link_key, picture_asked, safe_page};
use rustle_protocol::safelink;
use tracing::{debug, info, instrument};

use crate::CoreError;
use crate::mailbox::{Mailbox, closed};
use crate::types::{FileInfo, LinkCheck, MailRow, OpenMail, Person, Picture};

/// Attached pictures up to this size are unpacked with the mail.
const PREVIEW_LIMIT: usize = 15 * 1_048_576;

/// The pictures that came with the mail that is open: `cid:` address to type and bytes.
pub(crate) struct Opened {
    message: MessageId,
    inline: HashMap<String, (String, Vec<u8>)>,
    links: LinkTexts,
}

/// What the mail shows for each of its links, by the link's normal form.
type LinkTexts = HashMap<String, Vec<String>>;

/// Without this the web view lays a mail out as wide as a computer screen. The safe page
/// takes a mail's own tag out, so ours goes in next to the character set.
fn fit_phone(page: &str) -> String {
    const CHARSET: &str = "<meta charset=\"utf-8\">";
    const VIEWPORT: &str = "<meta name=\"viewport\" content=\"width=device-width\">";
    page.replacen(CHARSET, &format!("{CHARSET}{VIEWPORT}"), 1)
}

/// A mail without HTML, as a page.
fn text_page(text: &str) -> String {
    let escaped = text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    safe_page(&format!("<div style=\"white-space:pre-wrap;word-wrap:break-word\">{escaped}</div>")).0
}

#[uniffi::export]
impl Mailbox {
    /// Download the mail if needed and give back what the reading screen shows.
    #[instrument(skip(self))]
    pub async fn open_mail(&self, id: i64) -> Result<OpenMail, CoreError> {
        let message = MessageId(id);
        let summary = self.summary(message)?;
        let (opened, page_pictures, html, links) = self.unpack(message).await?;
        let web: Vec<String> = self.not_downloaded(&page_pictures)?;
        let sender = summary.from.as_ref().map(|a| a.email.clone()).unwrap_or_default();
        let folder = self.store.folder(summary.folder_id)?;
        let own = self.store.get_account(folder.account_id)?.config.email;
        let junk = folder.role == Some(FolderRole::Junk);
        let own_mail = matches!(folder.role, Some(FolderRole::Sent | FolderRole::Drafts));
        let trusted = !junk && !opened.sender_unconfirmed && self.store.pictures_allowed_from(&sender)?;
        let pictures_hidden = !web.is_empty() && !trusted;
        if !web.is_empty() && trusted {
            self.fetch_pictures(message, web).await?;
        }
        *self.opened.lock().unwrap_or_else(PoisonError::into_inner) = Some(Opened {
            message,
            inline: opened.inline.into_iter().map(|(src, mime, data)| (src, (mime, data))).collect(),
            links,
        });
        let body = opened.body;
        Ok(OpenMail {
            row: MailRow::new(&summary, folder.role),
            from_address: sender,
            to: summary.to.iter().map(|a| Person::new(a, &own)).collect(),
            cc: body.cc.iter().map(|a| Person::new(a, &own)).collect(),
            html: fit_phone(&html),
            pictures_hidden,
            scam: if own_mail { Vec::new() } else { body.scam.iter().map(ScamSign::explain).collect() },
            files: body
                .attachments
                .into_iter()
                .map(|a| FileInfo {
                    index: u32::try_from(a.index).unwrap_or(u32::MAX),
                    name: a.filename,
                    mime: a.mime,
                    size: a.size as u64,
                })
                .collect(),
        })
    }

    /// Look at a link of this mail before it goes to the browser.
    #[instrument(skip(self, url))]
    pub async fn check_link(&self, id: i64, url: String) -> Result<LinkCheck, CoreError> {
        if url.get(..7).is_some_and(|start| start.eq_ignore_ascii_case("mailto:")) {
            return Ok(LinkCheck { address: Some(url), site: String::new(), reasons: Vec::new() });
        }
        let Some(address) = safelink::clean_web_address(&url) else {
            info!("a link that is no clean web address is not opened");
            return Ok(LinkCheck { address: None, site: String::new(), reasons: Vec::new() });
        };
        let shown = self.shown_texts(MessageId(id), &address).await?;
        let check = safelink::check(&address, &shown);
        let reasons: Vec<String> = check.concerns.iter().map(|c| c.explain(&check.site)).collect();
        if !reasons.is_empty() {
            // Only how many: an address can carry personal tokens.
            info!(concerns = reasons.len(), "link held back for a check");
        }
        Ok(LinkCheck { address: Some(check.open), site: check.site, reasons })
    }

    /// Only the text of the mail, as a page that is just as safe.
    #[instrument(skip(self))]
    pub async fn clean_page(&self, id: i64) -> Result<String, CoreError> {
        let (opened, ..) = self.unpack(MessageId(id)).await?;
        Ok(fit_phone(&text_page(&opened.body.text)))
    }

    /// The user asked for the web pictures of this mail. Open it again afterwards.
    #[instrument(skip(self))]
    pub async fn show_pictures(&self, id: i64) -> Result<(), CoreError> {
        let message = MessageId(id);
        let (_, page_pictures, ..) = self.unpack(message).await?;
        let web = self.not_downloaded(&page_pictures)?;
        if web.is_empty() {
            return Ok(());
        }
        self.fetch_pictures(message, web).await
    }

    /// Write one file of the mail to `to`, a path the app picked. `index` is the one of
    /// [`FileInfo`]. A file that could not be written whole is not left behind.
    #[instrument(skip(self, to))]
    pub async fn save_file(&self, id: i64, index: u32, to: String) -> Result<(), CoreError> {
        let raw = self.raw(MessageId(id)).await?;
        let data = usize::try_from(index)
            .ok()
            .and_then(|i| attachment_bytes(&raw, i))
            .ok_or_else(|| CoreError::new("That file is no longer in this mail."))?;
        write_whole(Path::new(&to), &data).map_err(|e| CoreError::new(format!("The file could not be saved: {e}")))?;
        debug!(bytes = data.len(), "file saved");
        Ok(())
    }

    /// Answer a picture request of the web view. `request` is its path and query
    /// (`/pic?src=…`). Nothing for anything that is not a stored raster picture.
    pub fn picture(&self, id: i64, request: String) -> Option<Picture> {
        let src = picture_asked(&request)?;
        let (mime, data) = if src.starts_with("cid:") {
            let opened = self.opened.lock().unwrap_or_else(PoisonError::into_inner);
            opened.as_ref().filter(|o| o.message == MessageId(id))?.inline.get(&src)?.clone()
        } else {
            self.store.web_image(&src).ok().flatten()?
        };
        if data.is_empty() {
            return None;
        }
        Some(Picture { mime: safe_image_mime(&mime)?.to_string(), data })
    }
}

impl Mailbox {
    fn summary(&self, message: MessageId) -> Result<MessageSummary, CoreError> {
        self.store.message_summary(message)?.ok_or_else(|| CoreError::new("This mail is no longer there."))
    }

    /// What the mail shows for links to `url`.
    async fn shown_texts(&self, message: MessageId, url: &str) -> Result<Vec<String>, CoreError> {
        let Some(key) = normalized_link_key(url) else { return Ok(Vec::new()) };
        {
            let opened = self.opened.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(opened) = opened.as_ref().filter(|o| o.message == message) {
                return Ok(opened.links.get(&key).cloned().unwrap_or_default());
            }
        }
        // Another mail was opened since the one on screen: read this one again.
        let (.., mut links) = self.unpack(message).await?;
        Ok(links.remove(&key).unwrap_or_default())
    }

    /// The whole mail, downloaded first when it is not here yet.
    async fn raw(&self, message: MessageId) -> Result<Vec<u8>, CoreError> {
        if self.store.get_body(message)?.is_none() {
            let answer = self.events.wait_for_body(message);
            self.send(Command::FetchBody(message))?;
            answer.await.map_err(|_| closed())?.map_err(CoreError::new)?;
        }
        self.store.get_body(message)?.ok_or_else(|| CoreError::new("This mail is no longer there."))
    }

    /// The stored mail, unpacked: with the web pictures its page names, the page and
    /// what it shows for its links.
    async fn unpack(&self, message: MessageId) -> Result<(OpenedMail, Vec<String>, String, LinkTexts), CoreError> {
        let raw = self.raw(message).await?;
        let mut opened = open_mail(&raw, PREVIEW_LIMIT);
        let (pictures, html, mut links) = match opened.original.take().filter(|page| !page.refused) {
            Some(page) => (page.pictures, page.html, page.links),
            None => (Vec::new(), text_page(&opened.body.text), LinkTexts::new()),
        };
        for (url, text) in opened.body.lines.iter().flat_map(|line| safelink::link_runs(&line.spans)) {
            let Some(key) = normalized_link_key(url) else { continue };
            let texts = links.entry(key).or_default();
            if !text.trim().is_empty() && !texts.contains(&text) {
                texts.push(text);
            }
        }
        Ok((opened, pictures, html, links))
    }

    fn not_downloaded(&self, pictures: &[String]) -> Result<Vec<String>, CoreError> {
        let mut missing = Vec::new();
        for src in pictures.iter().filter(|src| !src.starts_with("cid:")) {
            if self.store.web_image(src)?.is_none() {
                missing.push(src.clone());
            }
        }
        Ok(missing)
    }

    async fn fetch_pictures(&self, message: MessageId, urls: Vec<String>) -> Result<(), CoreError> {
        debug!(count = urls.len(), "asking for web pictures");
        let answer = self.events.wait_for_pictures(message);
        self.send(Command::FetchImages { message, urls })?;
        answer.await.map_err(|_| closed())?.map_err(CoreError::new)
    }
}

fn write_whole(to: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut part = to.as_os_str().to_owned();
    part.push(".part");
    let part = Path::new(&part);
    let written = std::fs::write(part, data).and_then(|()| std::fs::rename(part, to));
    if written.is_err() {
        // Best effort: the error that matters is the one above.
        let _ = std::fs::remove_file(part);
    }
    written
}
