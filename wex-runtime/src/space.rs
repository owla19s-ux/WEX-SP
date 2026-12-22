//! Optional Linux free-space admission check. No file removal or reservation.
use super::*;

pub(super) fn parse_mib(raw: &str) -> io::Result<u64> {
    raw.parse::<u64>().ok().filter(|n| *n > 0)
        .and_then(|n| n.checked_mul(1024 * 1024))
        .ok_or_else(|| io::Error::other("expected a positive free-space floor in MiB"))
}

fn available(root: &Path) -> io::Result<u64> {
    let output = std::process::Command::new("df")
        .env("LC_ALL", "C").env_remove("POSIXLY_CORRECT")
        .args(["--block-size=1", "--output=avail", "--"]).arg(root).output()?;
    if output.status.success() {
        if let Some(bytes) = std::str::from_utf8(&output.stdout).ok()
            .and_then(|s| s.lines().nth(1)).and_then(|s| s.trim().parse().ok()) {
            return Ok(bytes);
        }
    }
    Err(io::Error::other("cannot read available bytes with GNU df"))
}

pub(super) fn check(root: &Path, floor: u64, cases: u64) -> io::Result<()> {
    // Per-task record allowance plus a manifest, a slot and a temporary write.
    let required = floor.checked_add((cases + 3) * LIMIT)
        .ok_or_else(|| io::Error::other("disk budget overflow"))?;
    let free = available(root)?;
    if free < required {
        return Err(io::Error::other(format!(
            "batch not submitted: {free} bytes free, {required} required including reserve"
        )));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(crate) fn report(dir: &str) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let tasks = GraphTasks::open(Path::new(dir))?;
    let free = available(&tasks.root)?;
    let (mut files, mut logical, mut allocated) = (0u64, 0u128, 0u128);
    for entry in fs::read_dir(&tasks.root)? {
        let metadata = match entry?.metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            other => other?,
        };
        if metadata.is_file() {
            files += 1;
            logical += u128::from(metadata.len());
            allocated += u128::from(metadata.blocks()) * 512;
        }
    }
    writeln!(io::stdout().lock(), "{}", json!({
        "files": files, "logical_bytes": u64::try_from(logical).map_err(|_| bad())?,
        "allocated_bytes": u64::try_from(allocated).map_err(|_| bad())?,
        "available_bytes": free
    }))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn report(_: &str) -> io::Result<()> {
    Err(io::Error::other("research-space requires Linux"))
}
