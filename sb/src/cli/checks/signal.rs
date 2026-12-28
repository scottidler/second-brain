//! Doctor checks: the Signal transport's link, state dir and unread messages.

use std::path::Path;

use borg::config::SignalConfig;

use super::{Finding, Severity, current_hostname, signal_rs_cli_findings};

/// Signal doctor section. Host-gated like the supervisor (`is_local_host`):
/// when the configured host differs from this machine the section
/// short-circuits at the host comparison and skips the state_dir / link
/// checks - the laptop is not expected to have a linked state on disk.
pub(super) fn findings() -> Vec<Finding> {
    let config = match borg::config::load_config::<borg::config::Config>(None) {
        Ok(c) => c,
        Err(e) => {
            return vec![Finding::error(
                format!("could not load borg config: {e}"),
                "ensure ~/.config/sb/borg.yml exists (sb bootstrap)",
            )];
        }
    };
    let Some(sg) = config.signal.as_ref() else {
        return vec![Finding::info("signal not configured (no `signal:` block in borg.yml)")];
    };
    findings_for(sg)
}

fn findings_for(sg: &SignalConfig) -> Vec<Finding> {
    let mut findings = Vec::new();
    if sg.host.trim().is_empty() {
        findings.push(Finding::error(
            "signal.host is empty",
            "set signal.host to the exact hostname of the machine that should run Signal ingest",
        ));
        return findings;
    }
    let current = current_hostname();
    if !current.eq_ignore_ascii_case(&sg.host) {
        findings.push(Finding::info(format!(
            "signal.host={:?}, hostname={current:?} (this machine does not run Signal ingest)",
            sg.host
        )));
        return findings;
    }

    // state_dir is internal to borg, not a config field: the canonical
    // path comes from vault::paths. See
    // docs/design/2026-05-24-signal-state-dir-internalization.md.
    let state_dir = vault::paths::borg_signal_state_dir();
    findings.extend(state_dir_findings(&state_dir));

    // Surface the signal-rs CLI presence; operators reach this check
    // before they ever try to link, so naming the install command up
    // front beats a cryptic "command not found" later.
    findings.extend(signal_rs_cli_findings());

    findings.extend(match borg::unread_signal_messages() {
        Ok(unread) => unread_findings(&unread, !sg.allowed_senders.is_empty()),
        Err(e) => vec![Finding::warn(
            format!("cannot tell whether Signal messages were lost: {e:#}"),
            "remove the file; borg writes a new one".to_string(),
        )],
    });

    // Live open + status probe, run on an isolated thread inside borg
    // (signal-rs futures are !Send) so sb's doctor carries no signal-rs
    // dependency.
    match borg::probe_signal(&state_dir) {
        Ok(borg::SignalProbe::Linked {
            account,
            device_id,
            linked_devices,
            bootstrapped,
        }) => {
            findings.push(Finding::ok(format!(
                "linked as account={account} device_id={device_id} linked_devices={linked_devices}"
            )));
            if !bootstrapped {
                findings.push(Finding::warn(
                    "linked but the phone->device sync session is not yet established - Note-to-Self will NOT be ingested until borg sends once",
                    format!(
                        "normally auto-fixed on borg (re)start; if it persists, run: signal-rs send --to self --state-dir {} \"ping\"",
                        state_dir.display()
                    ),
                ));
            }
        }
        Ok(borg::SignalProbe::NotLinked) => findings.push(Finding::error(
            format!("state_dir {} is not linked", state_dir.display()),
            format!("signal-rs link --name borg --state-dir {}", state_dir.display()),
        )),
        Ok(borg::SignalProbe::PartiallyLinked) => findings.push(Finding::error(
            format!("state_dir {} is partially linked", state_dir.display()),
            format!(
                "re-run signal-rs link --name borg --state-dir {} to resume",
                state_dir.display()
            ),
        )),
        Ok(borg::SignalProbe::Deauthorized) => findings.push(Finding::error(
            format!("state_dir {} is deauthorized", state_dir.display()),
            format!(
                "re-run signal-rs link --name borg --state-dir {} after re-authorizing on the primary phone",
                state_dir.display()
            ),
        )),
        Ok(borg::SignalProbe::OpenFailed(msg)) => findings.push(Finding::error(
            format!("Client::open failed: {msg}"),
            "inspect the signal-rs state directory; corruption usually requires re-linking",
        )),
        Ok(borg::SignalProbe::StatusFailed(msg)) => findings.push(Finding::warn(
            format!("status() failed (open succeeded): {msg}"),
            "transient; re-run `sb doctor` after the network stabilises",
        )),
        Err(e) => findings.push(Finding::error(
            format!("signal probe runtime failed: {e}"),
            "rebuild sb (this is a build-time runtime error, not a config issue)",
        )),
    }
    findings
}

/// A message borg could not read is one it never ingested. That matters for
/// the operator's own phone, and for a sender nobody could identify; other
/// people's messages matter only when some of them are allowed to send.
fn unread_findings(unread: &[borg::UnreadMessage], peers_ingested: bool) -> Vec<Finding> {
    use borg::DropSender;
    let days = borg::UNREAD_RETENTION.as_secs() / 86_400;
    let mut findings = Vec::new();
    for (sender, whose, lost) in [
        (DropSender::OwnAccount, "from your own phone", true),
        (DropSender::Unknown, "with no readable sender", true),
        (DropSender::Peer, "from other people", peers_ingested),
    ] {
        let messages: Vec<_> = unread.iter().filter(|m| m.sender == sender).collect();
        let Some(latest) = messages.iter().max_by_key(|m| m.last_seen_ms) else {
            continue;
        };
        let what = format!(
            "{} Signal message(s) {whose} could not be read in the last {days}d (latest: {})",
            messages.len(),
            latest.reason
        );
        findings.push(if lost {
            Finding::warn(
                format!("{what}; a Note to Self may be among them"),
                "journalctl --user -u borg | rg 'dropping envelope'; then update signal-rs".to_string(),
            )
        } else {
            Finding::info(format!("{what}; borg does not ingest these"))
        });
    }
    if findings.iter().all(|f| f.severity != Severity::Warn) {
        findings.push(Finding::ok(format!(
            "no Signal message borg would ingest was unreadable in the last {days}d"
        )));
    }
    findings
}

fn state_dir_findings(state_dir: &Path) -> Vec<Finding> {
    let mut findings = Vec::new();
    if !state_dir.exists() {
        findings.push(Finding::error(
            format!("state_dir {} does not exist", state_dir.display()),
            format!(
                "create it or run `signal-rs link --name borg --state-dir {}` to provision it",
                state_dir.display()
            ),
        ));
        return findings;
    }
    findings.push(Finding::ok(format!("state_dir exists at {}", state_dir.display())));
    findings
}

#[cfg(test)]
mod tests;
