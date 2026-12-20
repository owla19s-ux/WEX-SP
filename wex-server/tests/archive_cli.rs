#![cfg(target_os = "linux")]

use serde_json::{Value, json};
use std::{env, fs, path::PathBuf, process::{Command, Output, Stdio}, io::Write};
use wex_sp_parity::tasks::Store;
use wex_sp_parity::vault::archive_completed;

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

fn cli(dir: &std::path::Path, args: &[&str], stdin: Option<&[u8]>) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_wex-sp-parity"));
    cmd.arg(dir).args(args);
    if let Some(input) = stdin {
        use std::io::ErrorKind;
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        if let Err(e) = child.stdin.take().unwrap().write_all(input) {
            assert_eq!(e.kind(), ErrorKind::BrokenPipe);
        }
        child.wait_with_output().unwrap()
    } else {
        cmd.output().unwrap()
    }
}

#[test]
fn manual_archive_roundtrips_between_disjoint_vaults_without_modifying_runtime() {
    let p = Scratch(env::temp_dir().join(format!("wex-archive-test-{}", std::process::id())));
    fs::create_dir(&p.0).unwrap();
    let runtime = p.0.join("runtime");
    let vault = p.0.join("vault");
    let fresh = p.0.join("fresh");
    for dir in [&runtime, &vault, &fresh] { fs::create_dir(dir).unwrap(); }
    let runtime_arg = runtime.to_str().unwrap();
    {
        let mut store = Store::open(&runtime).unwrap();
        store.submit("synthetic", 11).unwrap();
    }
    assert!(!cli(&vault, &["archive", runtime_arg, "research", "synthetic"], None).status.success());
    Store::open(&runtime).unwrap().execute("synthetic").unwrap();
    let file = runtime.join("task-synthetic.txt");
    let before = fs::read(&file).unwrap();
    let tree_before = fs::read_dir(&runtime).unwrap().map(|entry| entry.unwrap().file_name()).collect::<std::collections::BTreeSet<_>>();

    let nested = runtime.join("nested");
    fs::create_dir(&nested).unwrap();
    assert!(archive_completed(&runtime, &runtime, "research", "synthetic").is_err());
    assert!(archive_completed(&runtime, &nested, "research", "synthetic").is_err());
    assert!(archive_completed(&runtime, &p.0, "research", "synthetic").is_err());
    let alias = p.0.join("runtime-alias");
    std::os::unix::fs::symlink(&runtime, &alias).unwrap();
    assert!(archive_completed(&runtime, &alias, "research", "synthetic").is_err());
    assert!(!runtime.join(".vault.lock").exists());
    assert!(!nested.join(".vault.lock").exists());
    fs::remove_dir(&nested).unwrap();

    fs::create_dir(vault.join(".archive-write.tmp")).unwrap();
    let failed = cli(&vault, &["archive", runtime_arg, "research", "synthetic"], None);
    assert!(!failed.status.success());
    assert!(failed.stdout.is_empty());
    fs::remove_dir(vault.join(".archive-write.tmp")).unwrap();

    let ok = cli(&vault, &["archive", runtime_arg, "research", "synthetic"], None);
    assert!(ok.status.success());
    assert_eq!(ok.stdout, b"archived id=8-research-synthetic\n");
    assert_eq!(cli(&vault, &["archive", runtime_arg, "research", "synthetic"], None).stdout, ok.stdout);
    let saved = cli(&vault, &["export", "8-research-synthetic"], None);
    assert!(saved.status.success());
    assert_eq!(cli(&vault, &["inspect", "8-research-synthetic"], None).stdout, saved.stdout);
    let data: Value = serde_json::from_slice(&saved.stdout).unwrap();
    assert_eq!(data["project"], "research");
    assert_eq!(data["task_id"], "synthetic");
    assert_eq!(data["platform_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(data["input"]["seed"], 11);
    assert_eq!(data["input"]["edges"], json!([["A","B"],["B","C"]]));
    assert_eq!(data["evidence"], "report-only");
    assert_eq!(data["result"]["round"], 6);
    assert_eq!(data["result"]["output"], "0.07504692277871072");

    assert!(!cli(&fresh, &["import"], Some(b"{corrupted")).status.success());
    let mut newer = data.clone();
    newer["schema"] = json!("wex-archive/2");
    assert!(!cli(&fresh, &["import"], Some(newer.to_string().as_bytes())).status.success());
    let mut invalid_shape = data.clone();
    invalid_shape["result"]["output"] = json!("NaN");
    assert!(!cli(&fresh, &["import"], Some(invalid_shape.to_string().as_bytes())).status.success());
    assert!(!cli(&fresh, &["inspect", "8-research-synthetic"], None).status.success());
    assert!(cli(&fresh, &["import"], Some(&saved.stdout)).status.success());
    assert!(cli(&fresh, &["import"], Some(&saved.stdout)).status.success());
    assert_eq!(cli(&fresh, &["inspect", "8-research-synthetic"], None).stdout, saved.stdout);

    let mut conflict = data.clone();
    conflict["input"]["seed"] = json!(12);
    let collision = cli(&fresh, &["import"], Some(conflict.to_string().as_bytes()));
    assert!(!collision.status.success());
    assert!(String::from_utf8_lossy(&collision.stderr).contains("different content"));
    assert_eq!(cli(&fresh, &["inspect", "8-research-synthetic"], None).stdout, saved.stdout);
    let after = fs::read_dir(&runtime).unwrap().map(|entry| entry.unwrap().file_name()).collect::<std::collections::BTreeSet<_>>();
    assert_eq!(after, tree_before);
    assert_eq!(fs::read(file).unwrap(), before);
}
