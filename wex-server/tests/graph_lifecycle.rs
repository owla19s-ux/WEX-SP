// Exercise the real loopback binary and CLI together on the supported store platform.
#[cfg(target_os = "linux")]
#[test]
fn graph_lifecycle() {
    let status = std::process::Command::new("python3")
        .arg("-I")
        .arg("tests/graph_http_smoke.py")
        .arg(env!("CARGO_BIN_EXE_wex-sp-parity"))
        .status()
        .expect("graph lifecycle requires Python 3");
    assert!(status.success());
}

#[cfg(target_os = "linux")]
#[test]
fn independent_engine() {
    let status = std::process::Command::new("python3")
        .args(["-I", "tests/independent.py"])
        .arg(env!("CARGO_BIN_EXE_wex-sp-parity"))
        .status()
        .expect("independent engine requires Python 3");
    assert!(status.success());
}

#[cfg(target_os = "linux")]
#[test]
fn durable_batch() {
    let status = std::process::Command::new("python3")
        .args(["-I", "tests/graph_batch.py"])
        .arg(env!("CARGO_BIN_EXE_wex-sp-parity"))
        .status()
        .expect("batch lifecycle requires Python 3");
    assert!(status.success());
}
