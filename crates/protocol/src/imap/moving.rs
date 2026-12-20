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
    pub async fn move_with_uids(
        &mut self,
        uids: &[u32],
        dest: &str,
        copied: &mut Vec<(u32, u32)>,
    ) -> Result<(), ProtocolError> {
        let mut mapped = Vec::new();
        let result = self.collect_moves(uids, dest, &mut mapped).await;
        copied.extend(mapped.into_iter().map(|(_, validity, uid)| (validity, uid)));
        result.map(|_| ())
    }

    /// Keep both sides of each COPYUID in wire order. A failed operation or an
    /// ambiguous receipt cannot be used to carry local state to another UID.
    pub async fn move_mapped(&mut self, uids: &[u32], dest: &str) -> Result<Vec<(u32, u32, u32)>, ProtocolError> {
        let mut mapped = Vec::new();
        if !self.collect_moves(uids, dest, &mut mapped).await? {
            mapped.clear();
        }
        Ok(mapped)
    }

    #[instrument(skip_all, fields(host = %self.host, count = uids.len(), dest = %folder_label(dest)))]
    async fn collect_moves(
        &mut self,
        uids: &[u32],
        dest: &str,
        mapped: &mut Vec<(u32, u32, u32)>,
    ) -> Result<bool, ProtocolError> {
        if uids.is_empty() {
            return Ok(true);
        }
        let mut unambiguous = true;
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
                unambiguous &= record_uids(line, chunk, mapped);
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
        Ok(unambiguous)
    }
}

/// A MOVE can send COPYUID in an untagged OK. Never trust an unrelated or oversized UID set.
fn record_uids(line: &Response<'_>, asked: &[u32], mapped: &mut Vec<(u32, u32, u32)>) -> bool {
    let outcome = match line {
        Response::Done { status: Status::Ok, outcome, .. } | Response::Data { status: Status::Ok, outcome } => outcome,
        _ => return true,
    };
    let Some(ResponseCode::CopyUid(validity, source, dest)) = outcome.code.as_ref() else { return true };
    let mut ordered = true;
    let Some(source) = expand(source, asked.len(), &mut ordered) else { return false };
    let Some(dest) = expand(dest, source.len(), &mut ordered) else { return false };
    if *validity == 0 || dest.len() != source.len() || !source.iter().all(|u| asked.contains(u)) {
        return false;
    }
    mapped.extend(source.into_iter().zip(dest).map(|(from, to)| (from, *validity, to)));
    ordered
}

fn expand(set: &[UidSetMember], limit: usize, ordered: &mut bool) -> Option<Vec<u32>> {
    let mut out = Vec::new();
    for member in set {
        let (a, b) = match member {
            UidSetMember::Uid(uid) => (*uid, *uid),
            UidSetMember::UidRange(range) => (*range.start(), *range.end()),
        };
        if a == 0 || b == 0 || a.abs_diff(b) as usize >= limit - out.len() {
            return None;
        }
        // Unordered sets still identify individual Inbox deliveries. Never
        // use the sorted result for pairing UIDs when either set was reordered.
        *ordered &= a <= b && out.last().is_none_or(|&last| last < a);
        out.extend(a.min(b)..=a.max(b));
    }
    out.sort_unstable();
    (!out.is_empty() && !out.windows(2).any(|p| p[0] == p[1])).then_some(out)
}
