//! The `trace` block every returned note carries.

use serde_json::json;
use tracing::warn;
use vault::search::NoteRow;

use super::OracleMcpServer;

impl OracleMcpServer {
    /// Build the `trace` block advertising staged-source availability.
    ///
    /// Pure echo + a calendar-date comparison; never reads borg config or the
    /// filesystem, because oracle runs on hosts that hold no source archive.
    /// Durability past the staging window is the daemon's `GET /trace/{id}`
    /// `source-durable` answer, not this block's. Shapes (per the design's API section):
    /// - no trace handle: `{ "available": false }` (other keys omitted)
    /// - trace, no expires: `available:true`, ref/ingested, expires omitted,
    ///   `within-window: null`
    /// - trace + parseable expires: full block, `within-window` = today <= expires
    /// - trace + unparseable expires: expires omitted, `within-window: null`,
    ///   and a single `warn!` (never fails the response)
    pub(super) fn trace_block(note: &NoteRow) -> serde_json::Value {
        if note.trace.is_empty() {
            return json!({ "available": false });
        }

        let mut block = serde_json::Map::new();
        block.insert("available".to_string(), json!(true));
        block.insert("ref".to_string(), json!(note.trace));
        if !note.ingested.is_empty() {
            block.insert("ingested".to_string(), json!(note.ingested));
        }

        // `within-window`: null when no/unparseable expiry, else today <= expires
        // on UTC calendar dates (matches the ledger's UTC-date convention).
        let within_window = if note.trace_expires.is_empty() {
            None
        } else {
            match chrono::NaiveDate::parse_from_str(&note.trace_expires, "%Y-%m-%d") {
                Ok(expires) => {
                    block.insert("expires".to_string(), json!(note.trace_expires));
                    Some(chrono::Utc::now().date_naive() <= expires)
                }
                Err(e) => {
                    warn!(
                        "trace-expires '{}' on {} is unparseable, reporting within-window=null: {e}",
                        note.trace_expires, note.path
                    );
                    None
                }
            }
        };
        block.insert("within-window".to_string(), json!(within_window));

        serde_json::Value::Object(block)
    }
}
