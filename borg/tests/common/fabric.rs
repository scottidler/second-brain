//! A working session distiller for tests, shared by the lib tests (through
//! `crate::stub_fabric`) and the integration tests (through `common::fabric`),
//! so it names no `borg` type.
//!
//! The stub is a symlink to the checked-in script, never a script written by
//! the test: exec of a just-written file can fail with "text file busy" while
//! a parallel test is forking, which would degrade a distill at random.

use std::path::{Path, PathBuf};

const SCRIPT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/stub-fabric.sh");
const BINARY: &str = "stub-fabric";
const REPLY: &str = "reply.yml";
const CALLS: &str = "calls";
const DURING: &str = "during-distill.sh";

/// One installed stub. Its reply is a file beside it, so a test changes what
/// the next distill returns without touching the config.
pub struct StubFabric {
    dir: PathBuf,
}

impl StubFabric {
    /// Install a stub in `dir`, answering with a default slug and summary.
    pub fn install(dir: &Path) -> Self {
        std::os::unix::fs::symlink(SCRIPT, dir.join(BINARY)).unwrap();
        let stub = Self { dir: dir.to_path_buf() };
        stub.reply("stub-session-slug", "The stub distilled this session.");
        stub
    }

    /// The stub already installed at `binary` (a `fabric.binary` value).
    pub fn at(binary: &str) -> Self {
        let dir = Path::new(binary).parent().unwrap().to_path_buf();
        Self { dir }
    }

    /// The value for `fabric.binary`.
    pub fn binary(&self) -> String {
        self.dir.join(BINARY).to_string_lossy().into_owned()
    }

    /// Answer every later distill with this slug and summary.
    pub fn reply(&self, slug: &str, summary: &str) {
        self.write_reply(REPLY, slug, summary);
    }

    /// Answer a later distill of a transcript containing `marker` with this
    /// slug and summary. No marker may contain another.
    #[allow(dead_code)]
    pub fn reply_for(&self, marker: &str, slug: &str, summary: &str) {
        self.write_reply(&format!("reply-for-{marker}.yml"), slug, summary);
    }

    /// Fail every later distill of a transcript containing `marker`.
    #[allow(dead_code)]
    pub fn fail_for(&self, marker: &str) {
        std::fs::write(self.dir.join(format!("fail-for-{marker}")), "").unwrap();
    }

    fn write_reply(&self, file: &str, slug: &str, summary: &str) {
        let claim = serde_yaml::Mapping::from_iter([("text".into(), "The stub made one claim.".into())]);
        let reply = serde_yaml::Mapping::from_iter([
            ("summary".into(), summary.into()),
            ("slug".into(), slug.into()),
            ("claims".into(), serde_yaml::Value::Sequence(vec![claim.into()])),
        ]);
        std::fs::write(self.dir.join(file), serde_yaml::to_string(&reply).unwrap()).unwrap();
    }

    /// Fail every later distill, until the next `reply`.
    pub fn fail(&self) {
        std::fs::remove_file(self.dir.join(REPLY)).unwrap();
    }

    /// How many times the stub has run.
    #[allow(dead_code)]
    pub fn calls(&self) -> usize {
        let log = self.dir.join(CALLS);
        if !log.exists() {
            return 0;
        }
        std::fs::read_to_string(log).unwrap().lines().count()
    }

    /// Move `from` to `to` while the next distill runs, the way cortex promotes
    /// a note during the model call. Sourced by the stub, never executed, so it
    /// cannot hit "text file busy". Later distills find `from` gone and skip it.
    #[allow(dead_code)]
    pub fn move_during_distill(&self, from: &Path, to: &Path) {
        let (from, to) = (from.display(), to.display());
        std::fs::write(
            self.dir.join(DURING),
            format!("[ ! -e '{from}' ] || mv '{from}' '{to}'\n"),
        )
        .unwrap();
    }
}
