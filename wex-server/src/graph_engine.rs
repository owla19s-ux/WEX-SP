//! Opt-in local handoff. A directory flock protects short transactions only.
//! One engine owns the slot. Never hold the transaction lock during computation.
use super::*;
use std::{fs::OpenOptions, thread, time::Duration};

impl GraphTasks {
    pub(super) fn guard(&self) -> io::Result<File> {
        let f = File::open(&self.root)?;
        f.lock()?;
        Ok(f)
    }

    pub(super) fn slot(&self) -> PathBuf {
        self.root.join(".graph-slot.json")
    }

    fn lease(&self) -> io::Result<Option<File>> {
        let path = self.root.join(".graph-engine.lock");
        match fs::symlink_metadata(&path) {
            Ok(m) if !m.is_file() => return Err(invalid()),
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => (),
        }
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        match f.try_lock() {
            Ok(()) => Ok(Some(f)),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(e)) => Err(e),
        }
    }
    pub(super) fn online(&self) -> io::Result<bool> {
        Ok(self.lease()?.is_none())
    }

    // A terminal slot can survive a crash between writing and moving it.
    fn publish(&self, job: &Record) -> io::Result<()> {
        let dest = self.path(&job.id);
        if dest.try_exists()? {
            return Err(invalid());
        }
        // Persist the notice first. The receiver checks for the published
        // result under the same lock, including after an interrupted rename.
        let out = event_dir(&self.root, ".graph-outbox")?;
        let tmp = out.join(".writing");
        match fs::remove_file(&tmp) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => (),
        }
        let mut file = File::create_new(&tmp)?;
        let status = if matches!(job.state, State::Completed(_)) {
            "completed"
        } else {
            "interrupted"
        };
        writeln!(file, "{}", serde_json::json!({"id":job.id,"status":status}))?;
        file.sync_all()?;
        drop(file);
        fs::rename(tmp, out.join(&job.id))?;
        File::open(out)?.sync_all()?;
        File::open(&self.root)?.sync_all()?;
        fs::rename(self.slot(), dest)?;
        File::open(&self.root)?.sync_all()
    }
    fn claim(&self) -> io::Result<Option<Record>> {
        let Some(mut job) = self.load(self.slot())? else {
            return Ok(None);
        };
        match job.state {
            State::Queued => {
                job.state = State::Running { round: 0, total: 0 };
                self.write_to(&job, self.slot())?;
                return Ok(Some(job));
            }
            State::Running { .. } => {
                job.state = State::Failed("graph_interrupted".into());
                self.write_to(&job, self.slot())?;
            }
            State::Completed(_) | State::Failed(_) => (),
            State::Pending => return Err(invalid()),
        }
        self.publish(&job)?;
        Ok(None)
    }
}

pub(crate) fn enqueue(dir: &str, id: &str) -> io::Result<()> {
    if !valid(id) {
        return Err(invalid());
    }
    let mut data = String::new();
    io::stdin()
        .take(graph::MAX_CONFIG_BYTES as u64 + 1)
        .read_to_string(&mut data)?;
    if data.len() > graph::MAX_CONFIG_BYTES {
        return Err(invalid());
    }
    let _store = Store::open(dir)?;
    let mut tasks = GraphTasks::open(Path::new(dir))?;
    tasks.external = true;
    let (_, fresh) = tasks.accept(id.into(), data)?;
    println!("id={id} new={fresh}");
    Ok(())
}

pub(crate) fn run_engine(dir: &str, ms: u64) -> io::Result<()> {
    if !cfg!(target_os = "linux") || ms > 1000 {
        return Err(invalid());
    }
    let tasks = GraphTasks::open(Path::new(dir))?;
    let (_lease, mut next) = {
        let _guard = tasks.guard()?;
        let lease = tasks
            .lease()?
            .ok_or_else(|| io::Error::other("engine already running"))?;
        (lease, tasks.claim()?)
    };
    loop {
        if let Some(mut job) = next.take() {
            let snapshot = job.snapshot.clone();
            let mut error = None;
            let result = graph::run_observed(&snapshot, |round, total| {
                if error.is_some() {
                    return;
                }
                if round == 1 || round % 100 == 0 || (ms > 0 && round % 10 == 0) {
                    job.state = State::Running { round, total };
                    error = tasks
                        .guard()
                        .and_then(|_guard| tasks.write_to(&job, tasks.slot()))
                        .err();
                }
                if ms > 0 && round < total {
                    thread::sleep(Duration::from_millis(ms));
                }
            });
            if let Some(e) = error {
                return Err(e);
            }
            job.state = match result {
                Ok(report) => State::Completed(report),
                Err(_) => State::Failed("invalid_graph_spec".into()),
            };
            let _guard = tasks.guard()?;
            tasks.write_to(&job, tasks.slot())?;
            tasks.publish(&job)?;
        }
        thread::sleep(Duration::from_millis(100));
        let _guard = tasks.guard()?;
        next = tasks.claim()?;
    }
}

fn event_dir(root: &Path, name: &str) -> io::Result<PathBuf> {
    let dir = root.join(name);
    match fs::create_dir(&dir) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => (),
    }
    if !fs::symlink_metadata(&dir)?.is_dir() {
        return Err(invalid());
    }
    Ok(dir)
}

impl GraphTasks {
    // One immutable terminal event per task. An atomic move to the service
    // inbox is the acknowledgement. Never scan historical result payloads.
    fn receive(&self) -> io::Result<()> {
        let _guard = self.guard()?;
        let out = event_dir(&self.root, ".graph-outbox")?;
        let inbox = event_dir(&self.root, ".graph-received")?;
        File::open(&self.root)?.sync_all()?;
        let mut moved = false;
        for entry in fs::read_dir(&out)?.take(64) {
            let entry = entry?;
            let name = entry.file_name();
            let Some(id) = name.to_str().filter(|s| valid(s)) else {
                continue;
            };
            if !entry.file_type()?.is_file() || !self.path(id).try_exists()? {
                continue;
            }
            fs::rename(entry.path(), inbox.join(id))?;
            moved = true;
        }
        if moved {
            File::open(inbox)?.sync_all()?;
            File::open(out)?.sync_all()?;
        }
        Ok(())
    }

    pub(crate) fn receive_events(&self) -> io::Result<()> {
        let tasks = Self::open(&self.root)?;
        tasks.receive()?;
        thread::Builder::new()
            .name("graph-receipts".into())
            .spawn(move || loop {
                thread::sleep(Duration::from_millis(500));
                if let Err(e) = tasks.receive() {
                    eprintln!("graph notice delivery failed: {e}");
                }
            })?;
        Ok(())
    }
}
