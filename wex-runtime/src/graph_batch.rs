//! One durable ordered queue per trusted Linux or Windows runtime. The engine derives
//! progress from published task records, so there is no second progress log.
use super::*;

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Batch {
    id: String,
    snapshots: Vec<String>,
    checksum: u64,
}

impl Batch {
    fn digest(&self) -> io::Result<u64> {
        let bytes = serde_json::to_vec(&("graph-batch-v1", &self.id, &self.snapshots))?;
        Ok(bytes.iter().fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
        }))
    }

    fn load(path: &Path) -> io::Result<Option<Self>> {
        match fs::symlink_metadata(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
            Ok(m) if m.is_file() && m.len() <= LIMIT => (),
            _ => return Err(invalid()),
        }
        let batch: Self = serde_json::from_slice(&fs::read(path)?)?;
        if !valid(&batch.id) || batch.id.len() > 61 || !(1..=64).contains(&batch.snapshots.len())
            || batch.digest()? != batch.checksum {
            return Err(io::Error::other("invalid batch manifest"));
        }
        Ok(Some(batch))
    }

    fn entries(&self) -> impl Iterator<Item = (String, &String)> {
        self.snapshots.iter().enumerate().map(|(n, s)| (format!("{}-{:02}", self.id, n+1), s))
    }
}

impl GraphTasks {
    fn batch_path(&self) -> PathBuf { self.root.join(".graph-batch.json") }

    pub(super) fn finished_batch(&self, id: &str) -> PathBuf {
        self.root.join(format!("graph-batch-{id}.json"))
    }

    pub(super) fn batch_active(&self) -> io::Result<bool> {
        match fs::symlink_metadata(self.batch_path()) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    // The caller holds the engine lease and has reconciled the requested plan.
    pub(super) fn local_entries(&self, id: &str) -> io::Result<Vec<(String, String)>> {
        let _guard = self.guard()?;
        let batch = Batch::load(&self.batch_path())?.filter(|b| b.id == id)
            .ok_or_else(|| io::Error::other("local batch identity changed"))?;
        Ok(batch.snapshots.into_iter().enumerate()
            .map(|(n, snapshot)| (format!("{id}-{:02}", n + 1), snapshot)).collect())
    }

    // Archived files are immutable. Check the manifest once per batch and
    // validate each record against the expected snapshot as it is consumed.
    pub(super) fn check_archive(&self, id: &str, expected: &[String]) -> io::Result<()> {
        let batch = Batch::load(&self.finished_batch(id))?
            .ok_or_else(|| io::Error::other(format!("unfinished batch {id}")))?;
        if batch.id != id || batch.snapshots != expected {
            return Err(io::Error::other("archived batch identity conflict"));
        }
        Ok(())
    }

    pub(super) fn archived_record(&self, id: &str, snapshot: &str) -> io::Result<Record> {
        let record = self.load_raw(self.path(id))?
            .ok_or_else(|| io::Error::other(format!("missing result {id}")))?;
        if record.id != id || record.snapshot != snapshot ||
            !matches!(&record.state, State::Completed(_) | State::Failed(_)) {
            return Err(io::Error::other(format!("invalid archived result {id}")));
        }
        Ok(record)
    }

    pub(super) fn published_case(&self, id: &str, snapshot: &str) -> io::Result<bool> {
        let Some(record) = self.load_raw(self.path(id))? else { return Ok(false) };
        if record.id != id || record.snapshot != snapshot ||
            !matches!(record.state, State::Completed(_) | State::Failed(_)) {
            return Err(io::Error::other("unexpected batch result identity or state"));
        }
        Ok(true)
    }

    // Called only under the directory guard when the engine slot is empty.
    pub(super) fn next_case(&self) -> io::Result<Option<Record>> {
        let Some(batch) = Batch::load(&self.batch_path())? else { return Ok(None) };
        for (id, snapshot) in batch.entries() {
            if self.published_case(&id, snapshot)? { continue; }
            return Ok(Some(Record {
                id, snapshot: snapshot.clone(), engine: engine_for(snapshot).into(),
                state: State::Queued, checkpoint: None, edits: Vec::new(),
            }));
        }
        let dest = self.finished_batch(&batch.id);
        if dest.try_exists()? { return Err(io::Error::other("batch manifest conflict")); }
        crate::platform::rename(self.batch_path(), dest)?;
        crate::platform::sync_dir(&self.root)?;
        Ok(None)
    }
}

pub(crate) fn batch_command(dir: &str, id: &str, status: bool) -> io::Result<()> {
    if !valid(id) || id.len() > 61 || !cfg!(any(target_os = "linux", windows)) {
        return Err(io::Error::other("expected a batch ID of 1 to 61 characters"));
    }
    let tasks = GraphTasks::open(Path::new(dir))?;
    let mut raw = String::new();
    if !status {
        io::stdin().take(graph::MAX_CONFIG_BYTES as u64 + 1).read_to_string(&mut raw)?;
    }
    println!("{}", batch_request(&tasks, id, (!status).then_some(raw.as_str()))?);
    Ok(())
}

pub fn batch_request(tasks: &GraphTasks, id: &str, body: Option<&str>) -> io::Result<serde_json::Value> {
    let snapshots = body.map(graph::batch_snapshots).transpose()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let value = reconcile(tasks, id, snapshots.as_deref(), body.is_some())?;
    if value.is_null() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "unknown batch"));
    }
    Ok(value)
}

// A read-only caller can also supply expected snapshots for identity checks.
pub(super) fn reconcile(tasks: &GraphTasks, id: &str, snapshots: Option<&[String]>, submit: bool)
    -> io::Result<serde_json::Value>
{
    if !valid(id) || id.len() > 61 || !cfg!(any(target_os = "linux", windows)) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let request = if let Some(snapshots) = snapshots {
        let mut batch = Batch { id: id.into(), snapshots: snapshots.to_vec(), checksum: 0 };
        batch.checksum = batch.digest()?;
        Some(batch)
    } else { None };
    let _guard = tasks.guard()?;
    let active = Batch::load(&tasks.batch_path())?;
    let done = Batch::load(&tasks.finished_batch(id))?;
    let finished = done.is_some();
    let busy = active.is_some();
    let existing = done.or_else(|| active.filter(|b| b.id == id));
    let fresh = existing.is_none();
    let batch = match (existing, request) {
        (Some(old), input) => {
            if old.id != id || input.as_ref().is_some_and(|b| b != &old) {
                return Err(io::Error::new(io::ErrorKind::AlreadyExists, "batch identity conflict"));
            }
            old
        }
        (None, _) if !submit => return Ok(serde_json::Value::Null),
        (None, None) => return Err(io::Error::new(io::ErrorKind::NotFound, "unknown batch")),
        (None, Some(batch)) => {
            if busy || tasks.slot().try_exists()? {
                return Err(io::Error::new(io::ErrorKind::WouldBlock, "graph runtime busy"));
            }
            for (case, _) in batch.entries() {
                if tasks.load(tasks.path(&case))?.is_some() {
                    return Err(io::Error::new(io::ErrorKind::AlreadyExists, "batch task ID already exists"));
                }
            }
            let tmp = tasks.root.join(".graph-batch.tmp");
            match fs::remove_file(&tmp) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => (),
            }
            let mut file = File::create_new(&tmp)?;
            file.write_all(&serde_json::to_vec(&batch)?)?;
            file.sync_all()?;
            crate::platform::rename(tmp, tasks.batch_path())?;
            crate::platform::sync_dir(&tasks.root)?;
            batch
        }
    };
    let mut cases = Vec::new();
    for (case, snapshot) in batch.entries() {
        let state = match tasks.lookup(&case)? {
            Some(r) if r.snapshot != *snapshot => return Err(io::Error::other("case snapshot conflict")),
            Some(r) => match r.state {
                State::Completed(_) => "completed",
                State::Failed(ref reason) if reason == "graph_interrupted" => "interrupted",
                State::Failed(_) => "failed",
                State::Running { .. } => "running",
                _ => "queued",
            },
            None if finished => return Err(io::Error::other("missing batch result")),
            None => "queued",
        };
        cases.push(serde_json::json!({"id":case,"status":state}));
    }
    drop(_guard);
    Ok(serde_json::json!({"id":id,"new":fresh,"finished":finished,"cases":cases}))
}
