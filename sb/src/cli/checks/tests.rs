use super::*;

fn make_signal(host: &str) -> SignalConfig {
    SignalConfig {
        allowed_senders: vec![],
        notification_recipient: None,
        host: host.to_string(),
        notetoself_rate_threshold_per_hour: 100,
    }
}

fn make_telegram(token: &str, host: Option<&str>) -> TelegramConfig {
    TelegramConfig {
        bot_token: token.to_string(),
        allowed_chat_ids: vec![],
        notification_chat_id: None,
        host: host.map(str::to_string),
    }
}

#[test]
fn signal_findings_host_mismatch_short_circuits() {
    let sg = make_signal("definitely-not-this-host-abc-xyz");
    let findings = signal_findings_for(&sg);
    assert_eq!(findings.len(), 1, "host mismatch must short-circuit");
    assert_eq!(findings[0].severity, Severity::Info);
    assert!(findings[0].message.contains("does not run Signal ingest"));
}

#[test]
fn signal_findings_empty_host_is_error() {
    let sg = make_signal("");
    let findings = signal_findings_for(&sg);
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

#[test]
fn telegram_findings_host_mismatch_short_circuits() {
    let tg = make_telegram("DUMMY_TOKEN_ENV_VAR", Some("definitely-not-this-host-abc-xyz"));
    let findings = telegram_findings_for(&tg);
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].severity, Severity::Info);
    assert!(findings[0].message.contains("does not run Telegram ingest"));
}

#[test]
fn firefox_finding_warns_on_snap_with_migration_fix() {
    use borg::extension::install::FirefoxInstall;
    let f = firefox_finding(&FirefoxInstall::Snap);
    assert_eq!(f.severity, Severity::Warn);
    assert!(f.message.contains("snap"));
    assert!(
        f.suggested_fix.as_deref().unwrap_or_default().contains("firefox-opt"),
        "snap fix must name the firefox-opt migration"
    );
}

#[test]
fn firefox_finding_ok_on_opt_tarball_and_info_on_unknown() {
    use borg::extension::install::FirefoxInstall;
    assert_eq!(
        firefox_finding(&FirefoxInstall::Tarball(std::path::PathBuf::from("/opt/firefox"))).severity,
        Severity::Ok
    );
    assert_eq!(firefox_finding(&FirefoxInstall::Unknown).severity, Severity::Info);
}

#[test]
fn telegram_findings_empty_token_is_error() {
    let tg = make_telegram("", None);
    let findings = telegram_findings_for(&tg);
    assert!(
        findings
            .iter()
            .any(|f| f.severity == Severity::Error && f.message.contains("bot-token")),
        "empty bot-token must emit Error finding"
    );
}

mod drift {
    use super::super::*;
    use serial_test::serial;

    pub(super) struct EnvGuard {
        key: &'static str,
        original: Option<std::ffi::OsString>,
    }

    impl EnvGuard {
        pub(super) fn set(key: &'static str, value: &Path) -> Self {
            let original = std::env::var_os(key);
            // SAFETY: env mutation for path-resolution tests; restored on Drop.
            unsafe { std::env::set_var(key, value) };
            Self { key, original }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            // SAFETY: restoring env.
            unsafe {
                match self.original.take() {
                    Some(v) => std::env::set_var(self.key, v),
                    None => std::env::remove_var(self.key),
                }
            }
        }
    }

    #[test]
    #[serial(env_xdg)]
    fn shared_config_missing_emits_errors() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _guard = EnvGuard::set("XDG_CONFIG_HOME", tmp.path());

        let findings = shared_config_findings();
        let errors: Vec<_> = findings.iter().filter(|f| f.severity == Severity::Error).collect();
        assert_eq!(
            errors.len(),
            2,
            "both SHIPPED shared YAMLs should be missing; tag-proposals.yml is generated state and no longer checked"
        );
        for f in &errors {
            assert!(f.suggested_fix.as_deref() == Some("sb bootstrap"));
        }
    }

    #[test]
    #[serial(env_xdg)]
    fn shared_config_match_emits_ok() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _guard = EnvGuard::set("XDG_CONFIG_HOME", tmp.path());
        crate::cli::bootstrap::extract_canonical_assets(false).expect("extract");

        let findings = shared_config_findings();
        assert!(
            findings.iter().all(|f| f.severity == Severity::Ok),
            "all match -> all Ok"
        );
    }

    #[test]
    #[serial(env_xdg)]
    fn shared_config_edit_emits_info() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _guard = EnvGuard::set("XDG_CONFIG_HOME", tmp.path());
        crate::cli::bootstrap::extract_canonical_assets(false).expect("extract");
        std::fs::write(tmp.path().join("sb").join("canonical-tags.yml"), "edited").expect("mutate");

        let findings = shared_config_findings();
        let info: Vec<_> = findings.iter().filter(|f| f.severity == Severity::Info).collect();
        assert!(info.iter().any(|f| f.message.contains("canonical-tags.yml")));
    }

    #[test]
    #[serial(env_xdg)]
    fn patterns_missing_emits_error() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _guard = EnvGuard::set("XDG_CONFIG_HOME", tmp.path());

        let findings = pattern_findings();
        assert!(
            findings
                .iter()
                .any(|f| f.severity == Severity::Error && f.message.contains("missing")),
            "missing patterns must emit Error: {:?}",
            findings
        );
    }

    #[test]
    #[serial(env_xdg)]
    fn patterns_match_emits_ok() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _guard = EnvGuard::set("XDG_CONFIG_HOME", tmp.path());
        crate::cli::bootstrap::extract_canonical_assets(false).expect("extract");

        let findings = pattern_findings();
        assert!(
            findings.iter().all(|f| f.severity == Severity::Ok),
            "all findings must be Ok when patterns match: {findings:?}"
        );
        assert!(
            findings.iter().any(|f| f.message.contains("patterns match binary")),
            "expected the patterns-match Ok: {findings:?}"
        );
    }

    #[test]
    #[serial(env_xdg)]
    fn fabric_cli_findings_emits_error_when_missing() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _guard = EnvGuard::set("PATH", tmp.path());

        let findings = super::super::fabric_cli_findings();
        assert!(findings.iter().any(|f| f.severity == Severity::Error
            && f.message.contains("fabric")
            && f.suggested_fix.as_deref() == Some(super::super::FABRIC_INSTALL_HINT)));
    }

    #[test]
    #[serial(env_xdg)]
    fn fabric_cli_findings_emits_ok_when_present() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let stub = tmp.path().join("fabric");
        std::fs::write(&stub, "#!/bin/sh\necho 'fabric 1.2.3'\n").expect("write stub");
        // chmod +x via a Permissions write
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let _guard = EnvGuard::set("PATH", tmp.path());

        let findings = super::super::fabric_cli_findings();
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].severity, Severity::Ok);
        assert!(findings[0].message.contains("fabric 1.2.3"));
    }

    #[test]
    #[serial(env_xdg)]
    fn signal_rs_cli_findings_emits_error_when_missing() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _guard = EnvGuard::set("PATH", tmp.path());

        let findings = super::super::signal_rs_cli_findings();
        assert!(findings.iter().any(|f| f.severity == Severity::Error
            && f.suggested_fix.as_deref() == Some(super::super::SIGNAL_RS_INSTALL_HINT)));
    }

    #[test]
    #[serial(env_xdg)]
    fn patterns_drift_emits_warn() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _guard = EnvGuard::set("XDG_CONFIG_HOME", tmp.path());
        crate::cli::bootstrap::extract_canonical_assets(false).expect("extract");
        let pattern_path = tmp.path().join("sb").join("patterns").join("distill-article.md");
        std::fs::write(&pattern_path, "drifted pattern body").expect("mutate pattern");

        let findings = pattern_findings();
        let warns: Vec<_> = findings.iter().filter(|f| f.severity == Severity::Warn).collect();
        assert_eq!(warns.len(), 1, "one drifted pattern -> one Warn: {:?}", findings);
        assert!(warns[0].message.contains("drifted"));
        assert_eq!(warns[0].suggested_fix.as_deref(), Some("sb bootstrap --force"));
    }
}

fn unit_file(contents: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("borg.service");
    std::fs::write(&path, contents).expect("write unit");
    (dir, path)
}

#[test]
fn drift_finding_warns_on_one_byte_edit_and_names_reinstall() {
    let rendered = "[Service]\nExecStart=/bin/sb borg daemon --start\n";
    let (_dir, path) = unit_file(&rendered.replace("sb borg", "sc borg"));
    let finding = drift_finding("borg.service", &path, rendered, "sb borg daemon --install").expect("drift");
    assert_eq!(finding.severity, Severity::Warn);
    assert!(finding.message.contains("borg.service"));
    assert!(
        finding
            .suggested_fix
            .as_deref()
            .unwrap()
            .contains("sb borg daemon --install"),
        "names the reinstall command: {finding:?}"
    );
}

#[test]
fn drift_finding_is_silent_for_a_fresh_install() {
    let rendered = "[Service]\nExecStart=/bin/sb borg daemon --start\n";
    let (_dir, path) = unit_file(rendered);
    assert!(drift_finding("borg.service", &path, rendered, "sb borg daemon --install").is_none());
}

#[test]
fn drift_finding_is_silent_when_the_unit_is_absent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("borg.service");
    assert!(drift_finding("borg.service", &path, "anything", "sb borg daemon --install").is_none());
}

#[test]
fn drift_finding_errors_when_the_unit_cannot_be_read() {
    // A directory at the unit path: exists, but is not readable as a file.
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("borg.service");
    std::fs::create_dir(&path).expect("mkdir");
    let finding = drift_finding("borg.service", &path, "x", "sb borg daemon --install").expect("read error");
    assert_eq!(finding.severity, Severity::Error);
}

#[test]
fn installed_vault_arg_reads_the_vault_flag_from_exec_start() {
    let unit = "[Service]\nExecStart=/bin/sb cortex --vault /srv/vault --log-level info daemon --start\n";
    assert_eq!(installed_vault_arg(unit), Some(PathBuf::from("/srv/vault")));
    assert_eq!(
        installed_vault_arg("[Service]\nExecStart=/bin/sb cortex daemon\n"),
        None
    );
}

/// A unit installed with `--vault` is current even when the config names a
/// different root: the flag, not the config, was install's input.
/// Serial with the XDG tests: `desired_systemd_unit` reads the service config
/// under `XDG_CONFIG_HOME`, which those tests repoint. This one repoints it
/// too, at an empty dir: left alone it parsed the host's live cortex.yml, so
/// the test's outcome depended on whatever that file held.
#[test]
#[serial_test::serial(env_xdg)]
fn cortex_drift_uses_the_vault_the_unit_was_installed_with() {
    let tmp = tempfile::TempDir::new().unwrap();
    let _guard = drift::EnvGuard::set("XDG_CONFIG_HOME", &tmp.path().join("xdg-config"));
    let flag_vault = tmp.path().join("flag-vault");
    let config_vault = tmp.path().join("config-vault");
    std::fs::create_dir_all(&flag_vault).unwrap();
    std::fs::create_dir_all(&config_vault).unwrap();
    let mut cfg = cortex::config::Config::default();
    cfg.vault.root_path = Some(config_vault.display().to_string());

    let installed = tmp.path().join("cortex.service");
    let rendered = cortex::daemon::desired_systemd_unit(&flag_vault, &cfg).unwrap();
    std::fs::write(&installed, &rendered).unwrap();
    assert!(
        cortex_drift_finding(&installed, &cfg).is_none(),
        "a --vault install is not drift"
    );

    std::fs::write(&installed, rendered.replace("--log-level", "--log-levels")).unwrap();
    assert!(
        cortex_drift_finding(&installed, &cfg).is_some(),
        "a changed unit still drifts"
    );
}

#[test]
fn oracles_own_files_are_no_strays_and_anything_else_is() {
    let dir = tempfile::tempdir().expect("tmp");
    let touch = |name: &str| std::fs::write(dir.path().join(name), "").expect("write");
    for name in [
        "oracle.db",
        "oracle.db-wal",
        "oracle.db-shm",
        "eval-cache.db",
        "serve-log.db",
        "serve-log.db-wal",
        "serve-log.db-shm",
    ] {
        touch(name);
    }
    let own: Vec<String> = stray_oracle_file_findings(dir.path())
        .into_iter()
        .map(|f| f.message)
        .collect();
    assert!(own.is_empty(), "{own:?}");

    let strays = ["eval-cache-2026-01-01.db", "oracle.db.bak", "serve-log.db-journal"];
    for name in strays {
        touch(name);
    }
    let mut warned = stray_oracle_file_findings(dir.path());
    warned.sort_by(|a, b| a.message.cmp(&b.message));
    let messages: Vec<&str> = warned.iter().map(|f| f.message.as_str()).collect();
    assert_eq!(
        messages,
        strays.map(|name| format!("stray backup in oracle dir: {name}"))
    );
    assert!(warned.iter().all(|f| f.severity == Severity::Warn));
}

/// The config section names a zero interval, and the stop budget is still
/// checked against that file.
#[test]
#[serial_test::serial(env_xdg)]
fn a_zero_cortex_interval_is_an_error_and_hides_no_other() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let _guard = drift::EnvGuard::set("XDG_CONFIG_HOME", tmp.path());
    std::fs::create_dir(tmp.path().join("sb")).expect("mkdir");
    let write = |yaml: &str| std::fs::write(vault::paths::cortex_config(), yaml).expect("write");
    let errors = |findings: Vec<Finding>, about: &str| -> Vec<String> {
        findings
            .into_iter()
            .filter(|f| f.severity == Severity::Error && f.message.contains(about))
            .map(|f| f.message)
            .collect()
    };

    write("daemon:\n  poll-interval: 0\n  stop-timeout-secs: 100\n");
    let config = errors(config_findings(), "cortex");
    assert_eq!(config.len(), 1, "{config:?}");
    assert!(
        config[0].contains("daemon.poll-interval must be at least 1"),
        "{config:?}"
    );
    let budget = errors(stop_timeout::findings(), "cortex stop budget");
    assert_eq!(budget.len(), 1, "{budget:?}");

    write("daemon:\n  poll-interval: 1\n");
    assert!(errors(config_findings(), "cortex").is_empty());
    assert!(errors(stop_timeout::findings(), "cortex stop budget").is_empty());
}

#[test]
#[serial_test::serial(env_xdg)]
fn the_data_dir_section_reports_a_stray_oracle_file() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let _guard = drift::EnvGuard::set("XDG_DATA_HOME", tmp.path());
    let dir = tmp.path().join("sb/oracle");
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(dir.join("oracle.db.bak"), "").expect("write");
    let messages: Vec<String> = data_dir_findings().into_iter().map(|f| f.message).collect();
    let stray = "stray backup in oracle dir: oracle.db.bak".to_string();
    assert!(messages.contains(&stray), "{messages:?}");
}
