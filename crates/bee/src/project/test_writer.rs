use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::{tempdir, TempDir};

pub const CHILD_ROOT: &str = "BEE_STORAGE_TEST_CHILD_ROOT";
pub(super) const CHILD_EXPECT_CONFLICT: &str = "BEE_STORAGE_TEST_CHILD_EXPECT_CONFLICT";
const CHILD_SIGNAL: &str = "BEE_STORAGE_TEST_CHILD_SIGNAL";
const CHILD_PHASE: &str = "BEE_STORAGE_TEST_CHILD_PHASE";

pub(super) fn checkpoint(phase: &str) {
    if std::env::var(CHILD_PHASE).as_deref() != Ok(phase) {
        return;
    }
    let signal = PathBuf::from(std::env::var_os(CHILD_SIGNAL).unwrap());
    fs::File::create(signal.join("paused")).unwrap();
    while !signal.join("continue").exists() {
        thread::park_timeout(Duration::from_millis(10));
    }
}

pub struct PausedWriter {
    process: Child,
    signal: TempDir,
}

impl PausedWriter {
    pub fn start(root: &Path, phase: &str, test: &str, expect_conflict: bool) -> Self {
        let signal = tempdir().unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", test, "--nocapture"])
            .env(CHILD_ROOT, root)
            .env(CHILD_SIGNAL, signal.path())
            .env(CHILD_PHASE, phase)
            .env_remove(CHILD_EXPECT_CONFLICT)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .creation_flags(0x0800_0000); // 不创建控制台窗口。
        if expect_conflict {
            command.env(CHILD_EXPECT_CONFLICT, "1");
        }
        let mut writer = Self {
            process: command.spawn().unwrap(),
            signal,
        };
        let deadline = Instant::now() + Duration::from_secs(15);
        while !writer.signal.path().join("paused").exists() {
            assert!(
                writer.process.try_wait().unwrap().is_none(),
                "{phase}: child exited early"
            );
            assert!(
                Instant::now() < deadline,
                "{phase}: child did not reach checkpoint"
            );
            thread::sleep(Duration::from_millis(10));
        }
        writer
    }

    pub fn stop(&mut self) {
        self.process.kill().unwrap();
        assert!(!self.process.wait().unwrap().success());
    }

    #[cfg(test)]
    pub(super) fn resume(&mut self) {
        fs::File::create(self.signal.path().join("continue")).unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(status) = self.process.try_wait().unwrap() {
                assert!(status.success(), "{status}");
                break;
            }
            assert!(Instant::now() < deadline, "child did not finish");
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for PausedWriter {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}
