//! MOVE and COPY with the destination UIDs assigned by the server (RFC 4315 and RFC 6851).

use async_imap::imap_proto::rfc4315::UidSetMember;
use async_imap::imap_proto::{Response, ResponseCode, Status};

use super::*;

impl ImapConnection {
    /// Check before a destructive folder operation, using the same capabilities as MOVE.
    pub async fn can_move_messages(&mut self) -> Result<bool, ProtocolError> {
        let caps = self.caps().await?;
        Ok(caps.has_move || caps.uidplus)
    }

    /// Move messages from the selected folder to `dest`.
    pub async fn move_messages(&mut self, uids: &[u32], dest: &str) -> Result<(), ProtocolError> {
        self.move_with_uids(uids, dest, &mut Vec::new()).await
    }

    /// Keep confirmed (UIDVALIDITY, UID) pairs even if removing the original later fails.
    #[instrument(skip_all, fields(host = %self.host, count = uids.len(), dest = %folder_label(dest)))]
    pub async fn move_with_uids(
        &mut self,
        uids: &[u32],
        dest: &str,
        copied: &mut Vec<(u32, u32)>,
    ) -> Result<(), ProtocolError> {
        if uids.is_empty() {
            return Ok(());
        }
        if !self.can_move_messages().await? {
            return Err(ProtocolError::Unsupported("moving mail safely requires MOVE or UIDPLUS"));
        }
        let has_move = self.caps().await?.has_move;
        let wire = self.wire_mailbox(dest).await;
        if wire.contains(['\0', '\r', '\n']) {
            return Err(ProtocolError::Unsupported("invalid destination folder"));
        }
        let quoted = wire.replace('\\', "\\\\").replace('"', "\\\"");
        let verb = if has_move { "MOVE" } else { "COPY" };
        for chunk in uidset::chunks(uids, 500) {
            let set = uidset::format(chunk);
            let command = format!("UID {verb} {set} \"{quoted}\"");
            self.ask(&command, |line| {
                if let Some((validity, assigned)) = assigned_uids(line, chunk) {
                    copied.extend(assigned.into_iter().map(|uid| (validity, uid)));
                }
            })
            .await?;
            if !has_move && let Err(e) = self.expunge_messages(chunk).await {
                // A broken session must still be discarded. Neither failure is safe to replay.
                if e.connection_lost() || e.half_read() {
                    return Err(e);
                }
                return Err(ProtocolError::Copied(e.to_string()));
            }
        }
        debug!(has_move, "messages moved");
        Ok(())
    }
}

/// A MOVE can send COPYUID in an untagged OK. Never trust an unrelated or oversized UID set.
fn assigned_uids(line: &Response<'_>, asked: &[u32]) -> Option<(u32, Vec<u32>)> {
    let outcome = match line {
        Response::Done { status: Status::Ok, outcome, .. } | Response::Data { status: Status::Ok, outcome } => outcome,
        _ => return None,
    };
    let ResponseCode::CopyUid(validity, source, dest) = outcome.code.as_ref()? else { return None };
    let source = expand(source, asked.len())?;
    if *validity == 0 || !source.iter().all(|u| asked.contains(u)) {
        return None;
    }
    let dest = expand(dest, source.len())?;
    (dest.len() == source.len()).then_some((*validity, dest))
}

fn expand(set: &[UidSetMember], limit: usize) -> Option<Vec<u32>> {
    let mut out = Vec::new();
    for member in set {
        let (a, b) = match member {
            UidSetMember::Uid(uid) => (*uid, *uid),
            UidSetMember::UidRange(range) => (*range.start(), *range.end()),
        };
        if a == 0 || b == 0 || a.abs_diff(b) as usize >= limit - out.len() {
            return None;
        }
        out.extend(a.min(b)..=a.max(b));
    }
    out.sort_unstable();
    (!out.is_empty() && !out.windows(2).any(|p| p[0] == p[1])).then_some(out)
}
