//! Single-writer local task storage for the synthetic three-cell fixture only.

use wex_engine::ChainState;
use wex_protocol::task_receipt::{Outcome, Receipt, ResultHandoff};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

const ROUNDS: u32 = 6;
const FORMAT: &str = "wex-task-v1";
const MAX_RECORD: u64 = 512;

/// The store remains a concrete three-cell adapter; its on-disk format is unchanged.
pub type Status = Outcome<ChainState>;

#[derive(Clone, Debug, PartialEq)]
pub struct Task {
    pub id: String,
    pub seed: u32,
    pub status: Status,
}

impl Task {
    pub fn receipt(&self) -> Receipt<'_> {
        self.status.receipt(&self.id)
    }

    pub fn result(&self) -> Option<ResultHandoff<'_, ChainState>> {
        self.status.result(&self.id)
    }
}

pub struct Store {
    root: PathBuf,
    // Advisory OS lock: keep the file open for the entire session.
    _lock: File,
}

fn error(kind: io::ErrorKind, msg: &'static str) -> io::Error {
    io::Error::new(kind, msg)
}

fn bad_record() -> io::Error {
    error(io::ErrorKind::InvalidData, "malformed synthetic task record")
}

fn parse<T: std::str::FromStr>(field: Option<&str>) -> io::Result<T> {
    field.and_then(|s| s.parse().ok()).ok_or_else(bad_record)
}

pub(crate) fn validate_id(id: &str) -> io::Result<()> {
    if !id.is_empty()
        && id.len() <= 64
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    {
        Ok(())
    } else {
        Err(error(io::ErrorKind::InvalidInput, "request ID must be 1–64 ASCII lowercase letters, digits, hyphens or underscores"))
    }
}

impl Store {
    /// The directory must already exist, be under the operator's control, and be on a local filesystem.
    pub fn open(root: impl AsRef<Path>) -> io::Result<Self> {
        Self::open_lock(root, true)
    }

    pub fn open_existing(root: impl AsRef<Path>) -> io::Result<Self> {
        Self::open_lock(root, false)
    }

    fn open_lock(root: impl AsRef<Path>, create: bool) -> io::Result<Self> {
        if !cfg!(any(target_os = "linux", windows)) {
            return Err(error(io::ErrorKind::Unsupported, "this task-store prototype supports Linux or Windows only"));
        }
        let root = fs::canonicalize(root)?;
        if !root.is_dir() {
            return Err(error(io::ErrorKind::InvalidInput, "task store is not a directory"));
        }
        let lock_path = root.join(".store.lock");
        match fs::symlink_metadata(&lock_path) {
            Ok(m) if m.is_file() => (),
            Ok(_) => return Err(error(io::ErrorKind::InvalidInput, "task lock is not a regular file")),
            Err(e) if create && e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let lock = OpenOptions::new().read(true).write(true).create(create).truncate(false).open(lock_path)?;
        lock.try_lock().map_err(|e| io::Error::other(format!("cannot take exclusive task-store lock: {e}")))?;
        Ok(Self { root, _lock: lock })
    }

    pub(crate) fn directory(&self) -> &Path { &self.root }

    fn path(&self, id: &str) -> io::Result<PathBuf> {
        validate_id(id)?;
        Ok(self.root.join(format!("task-{id}.txt")))
    }

    fn sync_dir(&self) -> io::Result<()> {
        crate::platform::sync_dir(&self.root)
    }

    fn persist(&self, task: &Task) -> io::Result<()> {
        let path = self.path(&task.id)?;
        let temp = self.root.join(".task-write.tmp");
        // Any stale temporary file is not a committed record. The lock makes removal exclusive.
        match fs::remove_file(&temp) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        {
            let mut f = OpenOptions::new().write(true).create_new(true).open(&temp)?;
            f.write_all(encode(task).as_bytes())?;
            f.sync_all()?;
        }
        crate::platform::rename(&temp, path)?;
        self.sync_dir().map_err(|e| io::Error::other(format!("record may have been replaced but directory sync failed; recheck status: {e}")))
    }

    pub fn status(&self, id: &str) -> io::Result<Task> {
        let path = self.path(id)?;
        if !fs::symlink_metadata(&path)?.is_file() {
            return Err(bad_record());
        }
        let mut s = String::new();
        File::open(path)?.take(MAX_RECORD + 1).read_to_string(&mut s)?;
        if s.len() as u64 > MAX_RECORD { return Err(bad_record()); }
        decode(id, &s)
    }

    /// The caller's request ID is also the local task ID. Same ID and seed are idempotent.
    pub fn submit(&mut self, id: &str, seed: u32) -> io::Result<Task> {
        match self.status(id) {
            Ok(task) if task.seed == seed => {
                // Also make a prior post-rename directory-sync failure retryable.
                self.sync_dir()?;
                return Ok(task);
            }
            Ok(_) => return Err(error(io::ErrorKind::AlreadyExists, "request ID already has a different seed")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let task = Task { id: id.to_owned(), seed, status: Status::Pending };
        self.persist(&task)?;
        Ok(task)
    }

    /// Execute only a pending task. A stale start is never retried automatically.
    pub fn execute(&mut self, id: &str) -> io::Result<Task> {
        let mut task = self.status(id)?;
        if task.status != Status::Pending {
            return Err(error(io::ErrorKind::InvalidInput, "task is not pending; inspect its persisted status"));
        }
        // Persist intent before computing. With the exclusive lock, a recovered
        // running marker means the prior invocation ended without a result.
        task.status = Status::Interrupted;
        self.persist(&task)?;
        let mut state = ChainState::new(task.seed);
        while state.advance(ROUNDS) {}
        task.status = Status::Completed(state);
        self.persist(&task)?;
        Ok(task)
    }
}

fn encode(task: &Task) -> String {
    let data = match task.status {
        Status::Pending => "pending".to_owned(),
        Status::Interrupted => "running".to_owned(),
        Status::Completed(s) => format!("complete {} {} {} {} {} {} {}",
            s.round, s.seed, s.cells[0].to_bits(), s.cells[1].to_bits(),
            s.cells[2].to_bits(), s.first_output.unwrap_or(0), s.peak.to_bits()),
    };
    format!("{FORMAT} {} {} {data}\n", task.id, task.seed)
}

fn decode(id: &str, text: &str) -> io::Result<Task> {
    let mut fields = text.split_ascii_whitespace();
    if fields.next() != Some(FORMAT) || fields.next() != Some(id) {
        return Err(bad_record());
    }
    let seed = parse(fields.next())?;
    let status = match fields.next() {
        Some("pending") => Status::Pending,
        Some("running") => Status::Interrupted,
        Some("complete") => {
            let round = parse(fields.next())?;
            let seed = parse(fields.next())?;
            let cells = [
                f64::from_bits(parse(fields.next())?),
                f64::from_bits(parse(fields.next())?),
                f64::from_bits(parse(fields.next())?),
            ];
            let first: u32 = parse(fields.next())?;
            let peak = f64::from_bits(parse(fields.next())?);
            if round != ROUNDS || first > round || !peak.is_finite() || !(0.0..1.0).contains(&peak)
                || cells.iter().any(|x| !(0.0..1.0).contains(x))
            {
                return Err(bad_record());
            }
            Status::Completed(ChainState { round, seed, cells, first_output: (first != 0).then_some(first), peak })
        }
        _ => return Err(bad_record()),
    };
    if fields.next().is_some() { return Err(bad_record()); }
    Ok(Task { id: id.to_owned(), seed, status })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            loop {
                let path = std::env::temp_dir().join(format!("wex-task-test-{}-{}",
                    std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
                match fs::create_dir(&path) {
                    Ok(()) => return Self(path),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("{e}"),
                }
            }
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
    }

    #[test]
    fn durable_submit_reopen_dedupe_and_conflict() {
        let root = Scratch::new();
        let expected = Store::open(&root.0).unwrap().submit("example", 11).unwrap();
        let mut reopened = Store::open(&root.0).unwrap();
        assert_eq!(reopened.status("example").unwrap(), expected);
        assert_eq!(reopened.submit("example", 11).unwrap(), expected);
        assert_eq!(reopened.submit("example", 12).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(reopened.status("example").unwrap(), expected);
    }

    #[test]
    fn complete_result_is_retained_and_not_run_twice() {
        let root = Scratch::new();
        let completed;
        {
            let mut store = Store::open(&root.0).unwrap();
            store.submit("result", 11).unwrap();
            completed = store.execute("result").unwrap();
        }
        let mut reopened = Store::open(&root.0).unwrap();
        assert_eq!(reopened.submit("result", 11).unwrap(), completed);
        assert_eq!(reopened.status("result").unwrap(), completed);
        let Status::Completed(s) = completed.status else { panic!("missing result") };
        assert_eq!((s.round, s.first_output, s.output()), (6, Some(3), 0.07504692277871072));
        assert!(reopened.execute("result").is_err());
    }

    #[test]
    fn stale_running_marker_is_interrupted_and_not_rerun() {
        let root = Scratch::new();
        {
            let mut store = Store::open(&root.0).unwrap();
            let mut started = store.submit("job", 11).unwrap();
            started.status = Status::Interrupted;
            store.persist(&started).unwrap();
        }
        let mut reopened = Store::open(&root.0).unwrap();
        assert_eq!(reopened.status("job").unwrap().status, Status::Interrupted);
        assert!(reopened.execute("job").is_err());
        assert_eq!(reopened.submit("job", 11).unwrap().status, Status::Interrupted);
    }

    #[test]
    fn errors_are_not_accepted_as_submissions() {
        let root = Scratch::new();
        let mut store = Store::open(&root.0).unwrap();
        fs::create_dir(root.0.join(".task-write.tmp")).unwrap();
        assert!(store.submit("not-written", 11).is_err());
        assert_eq!(store.status("not-written").unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn lock_excludes_other_handles_and_ids_cannot_escape() {
        let root = Scratch::new();
        let mut store = Store::open(&root.0).unwrap();
        assert!(Store::open(&root.0).is_err());
        for id in ["", "../outside", "a/b", "a\\b", ".", "x:y", "UPPER"] {
            assert_eq!(store.submit(id, 0).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        }
        drop(store);
        assert!(Store::open(&root.0).is_ok());
    }
}
