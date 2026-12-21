#[cfg(target_os = "linux")]
#[test]
fn durable_batch() {
    let status = std::process::Command::new("python3")
        .args(["-I", "tests/graph_batch.py"])
        .arg(env!("CARGO_BIN_EXE_wex-runtime"))
        .status()
        .expect("batch lifecycle requires Python 3");
    assert!(status.success());
}
