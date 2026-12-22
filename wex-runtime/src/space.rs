//! Optional Linux or Windows free-space admission check. No file removal or reservation.
use super::*;

pub(super) fn parse_mib(raw: &str) -> io::Result<u64> {
    raw.parse::<u64>().ok().filter(|n| *n > 0)
        .and_then(|n| n.checked_mul(1024 * 1024))
        .ok_or_else(|| io::Error::other("expected a positive free-space floor in MiB"))
}

#[cfg(windows)]
pub(super) use crate::platform::available;

#[cfg(not(windows))]
pub(super) fn available(root: &Path) -> io::Result<u64> {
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

#[cfg(any(target_os = "linux", windows))]
#[derive(Default)]
struct Usage {
    files: u64,
    logical: u64,
    allocated: u64,
}

#[cfg(any(target_os = "linux", windows))]
impl Usage {
    fn scan(&mut self, dir: &Path) -> io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let metadata = match entry.metadata() {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                other => other?,
            };
            if metadata.is_file() {
                self.files += 1;
                self.logical = self.logical.checked_add(metadata.len()).ok_or_else(bad)?;
                let bytes = crate::platform::allocated(&entry.path(), &metadata)?;
                self.allocated = self.allocated.checked_add(bytes).ok_or_else(bad)?;
            }
        }
        Ok(())
    }
}

#[cfg(any(target_os = "linux", windows))]
pub(crate) fn report(dir: &str) -> io::Result<()> {
    let tasks = GraphTasks::open(Path::new(dir))?;
    let free = available(&tasks.root)?;
    let mut top = Usage::default();
    top.scan(&tasks.root)?;
    let mut notices = Usage::default();
    // A delivery moves from outbox to received. Only visit known directories.
    // Avoid holding the engine lock across a potentially large directory scan.
    for name in [".graph-received", ".graph-outbox"] {
        let dir = tasks.root.join(name);
        match fs::symlink_metadata(&dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
            Ok(m) if m.is_dir() => notices.scan(&dir)?,
            _ => return Err(io::Error::other("invalid runtime notice directory")),
        }
    }
    writeln!(io::stdout().lock(), "{}", json!({
        "files": top.files, "logical_bytes": top.logical, "allocated_bytes": top.allocated,
        "notice_files": notices.files, "notice_allocated_bytes": notices.allocated,
        "runtime_logical_bytes": top.logical.checked_add(notices.logical).ok_or_else(bad)?,
        "runtime_allocated_bytes": top.allocated.checked_add(notices.allocated).ok_or_else(bad)?,
        "available_bytes": free
    }))
}

#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn report(_: &str) -> io::Result<()> {
    Err(io::Error::other("research-space requires Linux or Windows"))
}
