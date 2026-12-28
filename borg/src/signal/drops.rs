//! Record of the Signal messages `signal-rs` could not read, for `sb doctor`.
//!
//! A dropped Note to Self leaves no receipt and no note, so without this the
//! transport looks idle while it loses everything. The server redelivers an
//! unreadable message on every connect, so a message is stored once and its
//! `last_seen_ms` moves; one not seen for [`RETENTION`] is forgotten.

use std::path::{Path, PathBuf};
use std::time::Duration;

use eyre::{Context, Result};
use serde::{Deserialize, Serialize};
use signal_rs::{DropSender, DroppedEnvelope};

pub const RETENTION: Duration = Duration::from_secs(7 * 24 * 3600);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct UnreadMessage {
    pub sender: DropSender,
    pub sent_at_ms: u64,
    pub reason: String,
    pub last_seen_ms: u64,
}

/// The messages on record that were seen within [`RETENTION`] of `now_ms`. No
/// file means none was ever dropped; one that does not parse is an error.
pub(crate) fn read(path: &Path, now_ms: u64) -> Result<Vec<UnreadMessage>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).context(format!("read {}", path.display())),
    };
    let mut messages: Vec<UnreadMessage> = serde_json::from_str(&text).context(format!("parse {}", path.display()))?;
    forget_old(&mut messages, now_ms);
    Ok(messages)
}

fn forget_old(messages: &mut Vec<UnreadMessage>, now_ms: u64) {
    let retention_ms = RETENTION.as_millis() as u64;
    messages.retain(|m| now_ms.saturating_sub(m.last_seen_ms) <= retention_ms);
}

/// The daemon's side: the only writer of the file.
pub(crate) struct DropLog {
    path: PathBuf,
    messages: Vec<UnreadMessage>,
}

impl DropLog {
    /// A file that cannot be read starts an empty log: losing the record must
    /// not stop ingest.
    pub(crate) fn open(path: PathBuf, now_ms: u64) -> Self {
        let messages = read(&path, now_ms).unwrap_or_else(|e| {
            log::warn!("signal: starting an empty record of unreadable messages: {e:#}");
            Vec::new()
        });
        Self { path, messages }
    }

    pub(crate) fn record(&mut self, dropped: Vec<DroppedEnvelope>, now_ms: u64) {
        log::debug!("DropLog::record: dropped={}", dropped.len());
        if dropped.is_empty() {
            return;
        }
        for DroppedEnvelope {
            sender,
            sent_at_ms,
            reason,
        } in dropped
        {
            let known = self
                .messages
                .iter_mut()
                .find(|m| m.sender == sender && m.sent_at_ms == sent_at_ms);
            match known {
                Some(message) => {
                    message.reason = reason;
                    message.last_seen_ms = now_ms;
                }
                None => self.messages.push(UnreadMessage {
                    sender,
                    sent_at_ms,
                    reason,
                    last_seen_ms: now_ms,
                }),
            }
        }
        forget_old(&mut self.messages, now_ms);
        if let Err(e) = self.write() {
            log::warn!("signal: could not record unreadable messages: {e:#}");
        }
    }

    fn write(&self) -> Result<()> {
        let json = serde_json::to_vec(&self.messages)?;
        crate::pipeline::atomic::write_atomic(&self.path, &json)
    }
}

#[cfg(test)]
mod tests;
