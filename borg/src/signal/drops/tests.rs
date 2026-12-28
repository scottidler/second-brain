use super::*;

const HOUR_MS: u64 = 3_600_000;
const NOW: u64 = 1_800_000_000_000;

fn dropped(sender: DropSender, sent_at_ms: u64, reason: &str) -> DroppedEnvelope {
    DroppedEnvelope {
        sender,
        sent_at_ms,
        reason: reason.to_string(),
    }
}

fn log_file() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("signal-unread.json");
    (dir, path)
}

#[test]
fn a_redelivered_message_is_counted_once_across_restarts() {
    let (_dir, path) = log_file();
    for connect in 0..3 {
        let now = NOW + connect * HOUR_MS;
        DropLog::open(path.clone(), now).record(
            vec![
                dropped(DropSender::OwnAccount, 1, "no sender"),
                dropped(DropSender::OwnAccount, 2, "no sender"),
                dropped(DropSender::Peer, 1, "bad key"),
            ],
            now,
        );
    }
    let messages = read(&path, NOW + 2 * HOUR_MS).expect("read");
    assert_eq!(messages.len(), 3, "{messages:?}");
    assert!(messages.iter().all(|m| m.last_seen_ms == NOW + 2 * HOUR_MS));
}

#[test]
fn a_message_no_longer_redelivered_is_forgotten_after_the_retention() {
    let (_dir, path) = log_file();
    DropLog::open(path.clone(), NOW).record(vec![dropped(DropSender::OwnAccount, 1, "x")], NOW);
    let retention = RETENTION.as_millis() as u64;
    assert_eq!(read(&path, NOW + retention).expect("read").len(), 1);
    assert!(read(&path, NOW + retention + 1).expect("read").is_empty());
}

#[test]
fn no_file_is_no_drops_and_a_broken_one_is_an_error() {
    let (_dir, path) = log_file();
    assert!(read(&path, NOW).expect("no file").is_empty());
    std::fs::write(&path, "{").expect("write");
    assert!(read(&path, NOW).is_err());
    // The daemon carries on and replaces it.
    DropLog::open(path.clone(), NOW).record(vec![dropped(DropSender::Unknown, 1, "x")], NOW);
    assert_eq!(read(&path, NOW).expect("read").len(), 1);
}
