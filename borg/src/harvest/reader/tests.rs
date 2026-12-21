#![allow(clippy::unwrap_used)]
use super::*;

#[test]
fn bulk_args_pass_include_archived_when_asked() {
    let args =
        ClydeExportReader::new("clyde")
            .with_dormant_after("1d")
            .bulk_args(None, Some("2026-07-23"), Some(5), true);
    assert_eq!(
        args,
        [
            "--since",
            "2026-07-23",
            "--limit",
            "5",
            "--dormant-after",
            "1d",
            "--include-archived"
        ]
    );
}

#[test]
fn bulk_args_omit_include_archived_by_default() {
    let args = ClydeExportReader::new("clyde").bulk_args(Some(42), None, None, false);
    assert_eq!(args, ["--cursor", "42"]);
}
