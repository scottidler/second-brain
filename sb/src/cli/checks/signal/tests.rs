use super::*;
use crate::cli::checks::tests::drift::EnvGuard;

fn make_signal(host: &str) -> SignalConfig {
    SignalConfig {
        allowed_senders: vec![],
        notification_recipient: None,
        host: host.to_string(),
        notetoself_rate_threshold_per_hour: 100,
    }
}

#[test]
fn signal_findings_host_mismatch_short_circuits() {
    let sg = make_signal("definitely-not-this-host-abc-xyz");
    let findings = findings_for(&sg);
    assert_eq!(findings.len(), 1, "host mismatch must short-circuit");
    assert_eq!(findings[0].severity, Severity::Info);
    assert!(findings[0].message.contains("does not run Signal ingest"));
}

#[test]
fn signal_findings_empty_host_is_error() {
    let sg = make_signal("");
    let findings = findings_for(&sg);
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].severity, Severity::Error);
}

#[test]
fn signal_state_dir_missing_is_error() {
    let findings = state_dir_findings(Path::new("/nonexistent-signal-state-dir-xyz"));
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].severity, Severity::Error);
    assert!(findings[0].message.contains("does not exist"));
}

/// Only a message borg might have ingested is a warning.
#[test]
fn unread_signal_messages_warn_when_one_could_be_the_operators() {
    use borg::DropSender::{OwnAccount, Peer, Unknown};
    let severities = |senders: &[borg::DropSender], peers_ingested: bool| -> Vec<Severity> {
        let unread: Vec<_> = senders
            .iter()
            .zip(1..)
            .map(|(&sender, n)| borg::UnreadMessage {
                sender,
                sent_at_ms: n,
                reason: "missing credential in store: source_service_id".to_string(),
                last_seen_ms: n,
            })
            .collect();
        unread_findings(&unread, peers_ingested)
            .into_iter()
            .map(|f| f.severity)
            .collect()
    };
    assert_eq!(severities(&[], false), [Severity::Ok]);
    assert_eq!(severities(&[Peer, Peer], false), [Severity::Info, Severity::Ok]);
    assert_eq!(severities(&[Peer], true), [Severity::Warn]);
    assert_eq!(severities(&[OwnAccount, OwnAccount], false), [Severity::Warn]);
    assert_eq!(severities(&[Unknown], false), [Severity::Warn]);
    assert_eq!(
        severities(&[OwnAccount, Unknown, Peer], false),
        [Severity::Warn, Severity::Warn, Severity::Info]
    );
}

/// The section reads the file the daemon writes.
#[test]
#[serial_test::serial(env_xdg)]
fn the_signal_section_reports_the_messages_on_record() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let _guard = EnvGuard::set("XDG_DATA_HOME", tmp.path());
    let file = vault::paths::borg_signal_unread();
    std::fs::create_dir_all(file.parent().expect("parent")).expect("mkdir");
    let now = chrono::Utc::now().timestamp_millis();
    let one = |sent: u8| {
        format!(r#"{{"sender":"own-account","sent-at-ms":{sent},"reason":"no sender","last-seen-ms":{now}}}"#)
    };
    std::fs::write(&file, format!("[{},{}]", one(1), one(2))).expect("write");
    let findings = findings_for(&make_signal(&current_hostname()));
    let warned = findings
        .iter()
        .any(|f| f.severity == Severity::Warn && f.message.starts_with("2 Signal message(s) from your own phone"));
    assert!(warned, "{:?}", findings.iter().map(|f| &f.message).collect::<Vec<_>>());
}
