//! Opt-in local handoff. A directory flock protects short transactions only.
//! One engine owns the slot. Never hold the transaction lock during computation.
use super::*;
use std::{fs::OpenOptions, thread, time::Duration};

impl GraphTasks {
    pub(super) fn guard(&self) -> io::Result<File> {
        #[cfg(not(windows))]
        let f = File::open(&self.root)?;
        #[cfg(windows)]
        let f = {
            let path = self.root.join(".graph-transaction.lock");
            if fs::symlink_metadata(&path).is_ok_and(|m| !m.is_file()) {
                return Err(invalid());
            }
            OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?
        };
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
    fn publish(&self, job: &Record, notify: bool) -> io::Result<()> {
        let dest = self.path(&job.id);
        if dest.try_exists()? {
            return Err(invalid());
        }
        if notify { self.write_notice(job)?; }
        crate::platform::rename(self.slot(), dest)?;
        crate::platform::sync_dir(&self.root)
    }

    fn write_notice(&self, job: &Record) -> io::Result<()> {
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
        crate::platform::rename(tmp, out.join(&job.id))?;
        crate::platform::sync_dir(out)?;
        crate::platform::sync_dir(&self.root)?;
        Ok(())
    }

    fn claim(&self) -> io::Result<Option<Record>> {
        let job = match self.load(self.slot())? {
            Some(job) => job,
            None => match self.next_case()? {
                Some(case) => case,
                None => return Ok(None),
            },
        };
        self.start_or_finalize(job, true)
    }

    fn start_or_finalize(&self, mut job: Record, notify: bool) -> io::Result<Option<Record>> {
        match job.state {
            State::Queued => {
                job.check_frame()?;
                job.state = State::Running {
                    round: job.checkpoint.as_ref().map_or(0, |c| c.frame.round),
                    total: job.checkpoint.as_ref().map_or(0, |c| c.frame.report.rounds),
                    revision: job.edits.last().map_or(0, |e| e.revision),
                    mode: Mode::Batch,
                };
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
        self.publish(&job, notify)?;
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
    run_mode(dir, ms, None)
}

pub fn run_mode(dir: &str, ms: u64, on_ready: Option<fn(&Path) -> io::Result<()>>) -> io::Result<()> {
    if !cfg!(any(target_os = "linux", windows)) || ms > 1000 || (on_ready.is_some() && ms == 0) {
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
    if let Some(start) = on_ready {
        start(&tasks.root)?;
    }
    loop {
        if let Some(mut job) = next.take() {
            compute(&tasks, &mut job, ms)?;
            let _guard = tasks.guard()?;
            tasks.write_to(&job, tasks.slot())?;
            tasks.publish(&job, true)?;
            // Already holding the directory guard. Drain admitted work without
            // the idle polling delay between short experiments.
            if tasks.batch_active()? {
                next = tasks.claim()?;
                continue;
            }
        }
        thread::sleep(Duration::from_millis(100));
        let _guard = tasks.guard()?;
        next = tasks.claim()?;
    }
}

fn compute(tasks: &GraphTasks, job: &mut Record, ms: u64) -> io::Result<()> {
    let snapshot = job.snapshot.clone();
    let mut error = None;
    let saved = job.checkpoint.take();
    let mut history = job.edits.clone();
    let result = run_job(&snapshot, saved, &mut history, |round, values, report, changes, memory| {
        let total = report.rounds;
        if error.is_some() {
            return;
        }
        if ms > 0 {
            error = tasks.boundary(&job.id, round, report, values, ms, changes, memory).err();
        } else if round == 1 || round % 100 == 0 {
            job.state = State::Running {
                round,
                total,
                revision: job.edits.last().map_or(0, |e| e.revision),
                mode: Mode::Batch,
            };
            let frame = graph::Checkpoint {
                round, values: values.to_vec(), report: report.clone(),
            };
            error = job.save_frame(frame, memory)
                .and_then(|_| tasks.guard())
                .and_then(|_guard| tasks.write_to(job, tasks.slot()))
                .err();
        }
    });
    if let Some(e) = error {
        return Err(e);
    }
    job.edits = history;
    job.checkpoint = None;
    job.state = match result {
        Ok(report) => State::Completed(report),
        Err(_) => State::Failed("invalid_graph_spec".into()),
    };
    Ok(())
}

// Foreground execution is restricted to an offline research directory.
// Hold both existing leases across the whole plan, never the directory guard.
pub(super) struct LocalEngine<'a> {
    tasks: &'a GraphTasks,
    _store: Store,
    _lease: File,
}

impl<'a> LocalEngine<'a> {
    pub(super) fn open(tasks: &'a GraphTasks) -> io::Result<Self> {
        let store = Store::open(&tasks.root)?;
        let _guard = tasks.guard()?;
        let lease = tasks.lease()?.ok_or_else(|| io::Error::other("engine already running"))?;
        for name in [".graph-outbox", ".graph-received"] {
            match fs::symlink_metadata(tasks.root.join(name)) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e),
                Ok(_) => return Err(io::Error::other("local execution requires a dedicated offline directory")),
            }
        }
        Ok(Self { tasks, _store: store, _lease: lease })
    }

    pub(super) fn drain(&self, id: &str) -> io::Result<()> {
        let tasks = self.tasks;
        let entries = tasks.local_entries(id)?;
        for (case, snapshot) in entries {
            let next = {
                let _guard = tasks.guard()?;
                if tasks.published_case(&case, &snapshot)? { continue; }
                let job = match tasks.load(tasks.slot())? {
                    Some(r) if r.id == case && r.snapshot == snapshot => r,
                    Some(_) => return Err(io::Error::other("unexpected local slot identity")),
                    None => Record {
                        id: case, engine: engine_for(&snapshot).into(), snapshot,
                        state: State::Queued, checkpoint: None, edits: Vec::new(),
                    },
                };
                tasks.start_or_finalize(job, false)?
            };
            if let Some(mut job) = next {
                compute(tasks, &mut job, 0)?;
                let _guard = tasks.guard()?;
                tasks.write_to(&job, tasks.slot())?;
                tasks.publish(&job, false)?;
            }
        }
        // Revalidate the full prefix before using the normal archive path.
        let _guard = tasks.guard()?;
        if tasks.slot().try_exists()? || tasks.next_case()?.is_some() {
            return Err(io::Error::other("incomplete local batch"));
        }
        Ok(())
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
        crate::platform::sync_dir(&self.root)?;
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
            crate::platform::rename(entry.path(), inbox.join(id))?;
            moved = true;
        }
        if moved {
            crate::platform::sync_dir(inbox)?;
            crate::platform::sync_dir(out)?;
        }
        Ok(())
    }

    pub fn receive_events(&self) -> io::Result<()> {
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

impl GraphTasks {
    // A request reserves a revision. Only the engine confirms the new phase.
    pub fn control(&self, id: &str, revision: u64, action: &str) -> io::Result<Record> {
        let _guard = self.guard()?;
        let conflict = || io::Error::from(io::ErrorKind::AlreadyExists);
        let mut r = self
            .load(self.slot())?
            .filter(|r| r.id == id)
            .ok_or_else(conflict)?;
        if !self.external || !self.online()? {
            return Err(conflict());
        }
        r.check_frame()?;
        let State::Running {
            revision: current,
            mode,
            round,
            total,
        } = &mut r.state
        else {
            return Err(conflict());
        };
        if *current != revision || *round >= *total {
            return Err(conflict());
        }
        *mode = match (*mode, action) {
            (Mode::Running, "pause") => Mode::Pausing,
            (Mode::Paused, "step") => Mode::Stepping,
            (Mode::Paused, "resume") => Mode::Resuming,
            _ => return Err(conflict()),
        };
        *current = current.checked_add(1).ok_or_else(invalid)?;
        self.write_to(&r, self.slot())?;
        Ok(r)
    }

    fn boundary(&self, id: &str, round: usize, report: &Report, values: &[f64], ms: u64, changes: &mut Vec<graph::GainEdit>, memory: Option<&Memory>) -> io::Result<()> {
        let total = report.rounds;
        let deadline = std::time::Instant::now() + Duration::from_millis(ms);
        loop {
            {
                let _guard = self.guard()?;
                let mut r = self
                    .load(self.slot())?
                    .filter(|r| r.id == id)
                    .ok_or_else(invalid)?;
                let State::Running {
                    round: seen,
                    total: count,
                    mode,
                    ..
                } = &mut r.state
                else {
                    return Err(invalid());
                };
                let entering = *seen != round;
                let prev = *mode;
                *mode = match prev {
                    Mode::Batch | Mode::Resuming => Mode::Running,
                    Mode::Pausing => Mode::Paused,
                    Mode::Stepping if entering => Mode::Paused,
                    other => other,
                };
                let leave = round == total
                    || *mode == Mode::Stepping
                    || (*mode == Mode::Running && std::time::Instant::now() >= deadline);
                *seen = round;
                *count = total;
                if entering || *mode != prev {
                    if round == 1 || round % 10 == 0 || *mode == Mode::Paused {
                        r.save_frame(graph::Checkpoint {
                            round, values: values.to_vec(), report: report.clone(),
                        }, memory)?;
                    }
                    self.write_to(&r, self.slot())?;
                }
                if leave {
                    if changes.len() != r.edits.len() { *changes = r.edits; }
                    return Ok(());
                }
            }
            thread::sleep(Duration::from_millis(ms.clamp(1, 25)));
        }
    }
}


// Recovery is explicit and always creates a distinct task. The prior
// interruption and its terminal notice stay immutable.
pub(crate) fn recover(dir: &str, source: &str, target: &str) -> io::Result<()> {
    if !cfg!(any(target_os = "linux", windows)) || !valid(source) || !valid(target) || source == target {
        return Err(io::Error::other("invalid recovery request"));
    }
    let tasks = GraphTasks::open(Path::new(dir))?;
    let round = tasks.recover_as(source, target)?;
    println!("queued id={target} source={source} checkpoint={round}");
    Ok(())
}

impl GraphTasks {
    pub fn recover_as(&self, source: &str, target: &str) -> io::Result<usize> {
    if !valid(source) || !valid(target) || source == target {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let tasks = self;
    let _guard = tasks.guard()?;
    if tasks.batch_active()? || tasks.load(tasks.slot())?.is_some() {
        return Err(io::Error::new(io::ErrorKind::WouldBlock, "slot occupied; finalize interrupted work first"));
    }
    if tasks.load(tasks.path(target))?.is_some() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let mut job = tasks.load(tasks.path(source))?
        .filter(|r| r.id == source && matches!(&r.state, State::Failed(e) if e == "graph_interrupted"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "expected interrupted source"))?;
    job.check_frame()?;
    let saved = job.checkpoint.take().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no checkpoint"))?;
    let round = saved.frame.round;
    job.id = target.to_owned();
    job.state = State::Queued;
    job.save_frame(saved.frame, saved.memory.as_ref())?;
    tasks.write_to(&job, tasks.slot())?;
    Ok(round)
    }
}


impl GraphTasks {
    pub fn set_gain(&self, id: &str, expected: u64, cell: String,
                          gain: f64, source: &str) -> io::Result<Record> {
        let _guard = self.guard()?;
        let conflict = || io::Error::from(io::ErrorKind::AlreadyExists);
        if !self.external || !self.online()? { return Err(conflict()); }
        let mut job = self.load(self.slot())?.filter(|r| r.id == id).ok_or_else(conflict)?;
        job.check_frame()?;
        let State::Running { mode: Mode::Paused, revision, round, total } = &mut job.state
            else { return Err(conflict()); };
        if expected != *revision || *round >= *total { return Err(conflict()); }
        let spec: serde_json::Value = serde_json::from_str(&job.snapshot)?;
        if !matches!(spec["format"].as_str(), Some("fixed-pulse-v2" | "input-graph-v1")) || !(-100.0..=100.0).contains(&gain)
            || job.edits.len() >= 256 { return Err(invalid()); }
        let i = spec["nodes"].as_array().and_then(|a| a.iter().position(|v| v.as_str() == Some(cell.as_str())))
            .ok_or_else(invalid)?;
        let initial = spec["parameters"]["gains"][i].as_f64().ok_or_else(invalid)?;
        let before = job.edits.iter().rev().find(|e| e.cell == cell).map_or(initial, |e| e.gain);
        let frame = job.checkpoint.take().filter(|s| s.frame.round == *round).ok_or_else(invalid)?.frame;
        *revision = revision.checked_add(1).ok_or_else(invalid)?;
        job.edits.push(graph::GainEdit {
            cell, gain, before, after_round: *round, revision: *revision, source: source.to_owned(),
        });
        job.save_frame(frame, None)?;
        self.write_to(&job, self.slot())?;
        Ok(job)
    }
}
