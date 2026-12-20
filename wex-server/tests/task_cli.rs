#![cfg(target_os = "linux")]

use std::{env, fs, path::PathBuf, process::{Command, Output}};
use wex_sp_parity::tasks::Store;

struct Root(PathBuf);

impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn cli(root: &Root, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wex-sp-parity"))
        .arg(&root.0)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn separate_cli_invocations_reopen_records_and_respect_lock() {
    let root = Root(env::temp_dir().join(format!("wex-cli-test-{}", std::process::id())));
    fs::create_dir(&root.0).unwrap();

    let pending = cli(&root, &["submit", "sample", "11"]);
    assert!(pending.status.success());
    assert_eq!(pending.stdout, b"id=sample seed=11 status=pending\n");
    assert_eq!(cli(&root, &["submit", "sample", "11"]).stdout, pending.stdout);
    assert!(!cli(&root, &["submit", "sample", "12"]).status.success());

    {
        let _guard = Store::open(&root.0).unwrap();
        let refused = cli(&root, &["run", "sample"]);
        assert!(!refused.status.success());
        assert!(String::from_utf8_lossy(&refused.stderr).contains("exclusive task-store lock"));
    }
    let completed = cli(&root, &["run", "sample"]);
    assert!(completed.status.success());
    let text = String::from_utf8_lossy(&completed.stdout);
    assert!(text.starts_with("id=sample seed=11 status=completed\n"));
    assert!(text.contains("round=6"));
    assert_eq!(cli(&root, &["status", "sample"]).stdout, completed.stdout);
    assert!(!cli(&root, &["run", "sample"]).status.success());
}
