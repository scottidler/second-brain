//! The serve log end to end: the built `sb` binary against a temp vault, with
//! every XDG root in the temp dir, so neither the live index nor the live log
//! is in reach.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;

const NOTE: &str = "notes/zebra.md";

struct Host {
    home: tempfile::TempDir,
}

impl Host {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let vault = home.path().join("vault");
        std::fs::create_dir_all(vault.join("notes")).unwrap();
        std::fs::create_dir(vault.join(".obsidian")).unwrap();
        std::fs::write(
            vault.join(NOTE),
            "---\ntitle: Zebra\ntype: article\n---\n\nzebra stripes\n",
        )
        .unwrap();
        let host = Self { home };
        host.configure("");
        host
    }

    fn configure(&self, extra: &str) {
        let root = self.home.path().join("vault");
        std::fs::write(
            self.config(),
            format!("vault:\n  root-path: {}\n{extra}", root.display()),
        )
        .unwrap();
    }

    fn config(&self) -> PathBuf {
        self.home.path().join("oracle.yml")
    }

    fn log(&self) -> PathBuf {
        self.home.path().join("data/sb/oracle/serve-log.db")
    }

    fn command(&self, args: &[&str]) -> Command {
        let home: &Path = self.home.path();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_sb"));
        cmd.args(["oracle", "-c"])
            .arg(self.config())
            .args(args)
            .env("HOME", home)
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env("XDG_DATA_HOME", home.join("data"))
            .env("XDG_STATE_HOME", home.join("state"))
            .env("XDG_CACHE_HOME", home.join("cache"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// Run and require success, returning stdout.
    fn stdout(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn search(&self, query: &str) {
        let args = format!(r#"{{"query": "{query}", "mode": "bm25"}}"#);
        self.stdout(&["call", "knowledge_search", "--json", &args]);
    }

    fn json_log(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.stdout(&[&["log"], args].concat())).unwrap()
    }
}

#[test]
fn a_cli_call_is_logged_as_cli_and_shown_by_log() {
    let host = Host::new();
    host.search("zebra");
    host.stdout(&["call", "note_read", "--json", r#"{"path": "notes/zebra.md"}"#]);

    // Piped, so json with no --format.
    let log = host.json_log(&[]);
    assert_eq!(log["count"], 1);
    assert_eq!(log["searches"][0]["client"], "cli");
    assert_eq!(log["searches"][0]["query"], "zebra");
    assert_eq!(log["searches"][0]["results"][0], NOTE);
    assert_eq!(log["reads"][0]["path"], NOTE);

    let yaml = host.stdout(&["log", "--format", "yaml"]);
    let parsed: Value = serde_yaml::from_str(&yaml).unwrap();
    assert!(!yaml.starts_with('{'), "{yaml}");
    assert_eq!(parsed["searches"][0]["query"], "zebra");
}

#[test]
fn since_bounds_the_window_and_refuses_garbage() {
    let host = Host::new();
    host.search("zebra");
    assert_eq!(host.json_log(&["--since", "1h"])["count"], 1);
    assert_eq!(host.json_log(&["--since", "2099-01-01"])["count"], 0);

    let out = host.run(&["log", "--since", "yesterdayish"]);
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("could not parse --since"), "{stderr}");
}

#[test]
fn gaps_never_lists_a_cli_search() {
    let host = Host::new();
    host.search("nothingmatchesthis");
    assert_eq!(host.json_log(&[])["searches"][0]["result-count"], 0);
    let gaps = host.json_log(&["--gaps"]);
    assert_eq!(gaps["count"], 0);
    assert!(gaps.get("reads").is_none(), "{gaps}");
}

#[test]
fn the_kill_switch_writes_no_file_and_log_says_so() {
    let host = Host::new();
    host.configure("serve-log:\n  enabled: false\n");
    host.search("zebra");
    assert!(!host.log().exists());

    let out = host.run(&["log"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("no serve log at"), "{stderr}");
}

/// Real processes, all racing to create the file, as parallel Claude Code
/// sessions do.
#[test]
fn concurrent_processes_lose_no_rows() {
    const PROCESSES: usize = 12;
    let host = Host::new();
    // Build the index first: this test is about the log.
    host.stdout(&["index"]);
    let calls: Vec<_> = (0..PROCESSES)
        .map(|_| {
            host.command(&["call", "note_read", "--json", r#"{"path": "notes/zebra.md"}"#])
                .spawn()
                .unwrap()
        })
        .collect();
    for call in calls {
        let out = call.wait_with_output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
    assert_eq!(host.json_log(&[])["reads"].as_array().unwrap().len(), PROCESSES);
}
