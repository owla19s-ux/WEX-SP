//! The enclosing API holds the runtime directory's exclusive Store lock.
//! A pending record with no live worker is interrupted, never silently replayed.
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};
use wex_sp_parity::graph::Report;

const ENGINE: &str = "fixed-pulse-v1/0.1.0";
use wex_sp_parity::mechanism::{Memory, Plan};

const INPUT_GRAPH: &str = "input-graph/0.1.0";
const PROBE: &str = "mechanism-probe/0.1.0";

fn engine_for(snapshot: &str) -> &'static str {
    #[derive(Deserialize)]
    struct Header { format: String }
    match serde_json::from_str::<Header>(snapshot) {
        Ok(h) if matches!(h.format.as_str(), "capacity-probe-v1" | "clock-probe-v1" | "capacity-probe-v2" | "clock-probe-v2") => PROBE,
        Ok(h) if h.format == "input-graph-v1" => INPUT_GRAPH,
        _ => ENGINE,
    }
}

pub(super) fn run_job(snapshot: &str, saved: Option<Saved>, edits: &mut Vec<graph::GainEdit>,
           mut after: impl FnMut(usize, &[f64], &Report, &mut Vec<graph::GainEdit>, Option<&Memory>))
    -> Result<Report, graph::Error>
{
    if snapshot.len() > graph::MAX_CONFIG_BYTES {
        return Err(graph::Error::Invalid("specification is too large"));
    }
    if engine_for(snapshot) != PROBE {
        if saved.as_ref().is_some_and(|s| s.memory.is_some()) {
            return Err(graph::Error::Invalid("unexpected mechanism state"));
        }
        return graph::run_edited(snapshot, saved.map(|s| s.frame), edits,
            |n, values, report, history| after(n, values, report, history, None));
    }
    if !edits.is_empty() { return Err(graph::Error::Invalid("unsupported gain history")); }
    let plan: Plan = serde_json::from_str(snapshot).map_err(graph::Error::Spec)?;
    let checkpoint = match saved {
        Some(s) => Some((s.frame, s.memory.ok_or(graph::Error::Invalid("missing mechanism state"))?)),
        None => None,
    };
    plan.run(checkpoint, |n, values, report, memory| after(n, values, report, edits, Some(memory)))
        .map_err(graph::Error::Invalid)
}

const MAX_ACTIVE: usize = 8;

#[derive(Serialize, Deserialize)]
pub(super) enum State {
    Pending,
    Queued,
    Running {
        round: usize,
        total: usize,
        #[serde(default)]
        revision: u64,
        #[serde(default)]
        mode: Mode,
    },
    Failed(String),
    Completed(Report),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    pub id: String,
    pub snapshot: String,
    engine: String,
    pub state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<Saved>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edits: Vec<graph::GainEdit>,

}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Mode {
    #[default]
    Batch,
    Running,
    Pausing,
    Paused,
    Stepping,
    Resuming,
}

pub(crate) struct GraphTasks {
    root: PathBuf,
    active: HashSet<String>,
    pub(crate) external: bool,
}

impl GraphTasks {
    pub(crate) fn open(dir: &Path) -> io::Result<Self> {
        Ok(Self {
            root: dir.canonicalize()?,
            active: HashSet::new(),
            external: false,
        })
    }

    // All callers validate task IDs before entering this module.
    fn path(&self, id: &str) -> PathBuf {
        self.root.join(format!("graph-v1-{id}.json"))
    }

    fn commit(&self, r: &Record) -> io::Result<()> {
        self.write_to(r, self.path(&r.id))
    }

    fn write_to(&self, r: &Record, destination: PathBuf) -> io::Result<()> {
        let tmp = self.root.join(".graph-write.tmp");
        match fs::remove_file(&tmp) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let mut f = File::create_new(&tmp)?;
        f.write_all(&serde_json::to_vec(r)?)?;
        f.sync_all()?;
        fs::rename(tmp, destination)?;
        File::open(&self.root)?.sync_all()
    }

    pub(super) fn read(&self, id: &str) -> io::Result<Option<Record>> {
        let _guard = self.guard()?;
        self.lookup(id)
    }

    fn lookup(&self, id: &str) -> io::Result<Option<Record>> {
        if let Some(r) = self.load(self.path(id))? {
            if r.id != id {
                return Err(invalid());
            }
            return Ok(Some(r));
        }
        let mut slot = self.load(self.slot())?.filter(|r| r.id == id);
        if let Some(r) = &mut slot {
            if matches!(r.state, State::Running { .. }) && !self.online()? {
                r.state = State::Failed("graph_interrupted".into());
            }
        }
        Ok(slot)
    }

    fn load_raw(&self, path: PathBuf) -> io::Result<Option<Record>> {
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
            Ok(m) if m.is_file() && m.len() <= 4 * 1024 * 1024 => (),
            _ => return Err(io::Error::other("invalid graph record")),
        }
        let r: Record = serde_json::from_slice(&fs::read(path)?)?;
        if !valid(&r.id) || r.engine != engine_for(&r.snapshot) {
            return Err(io::Error::other("graph identity mismatch"));
        }
        Ok(Some(r))
    }

    fn load(&self, path: PathBuf) -> io::Result<Option<Record>> {
        let Some(mut r) = self.load_raw(path)? else { return Ok(None) };
        if matches!(r.state, State::Pending) && !self.active.contains(&r.id) {
            r.state = State::Failed("graph_interrupted".into());
        }
        Ok(Some(r))
    }

    pub(super) fn accept(&mut self, id: String, snapshot: String) -> io::Result<(Record, bool)> {
        let _guard = self.guard()?;
        if let Some(r) = self.lookup(&id)? {
            if snapshot != r.snapshot {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            File::open(&self.root)?.sync_all()?;
            return Ok((r, false));
        }
        if self.active.len() >= MAX_ACTIVE || self.batch_active()? {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let r = Record {
            id,
            engine: engine_for(&snapshot).into(),
            snapshot,
            state: State::Pending,
            checkpoint: None,
            edits: Vec::new(),
        };
        if self.external {
            if self.load(self.slot())?.is_some() {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            let queued = Record {
                state: State::Queued,
                ..r
            };
            self.write_to(&queued, self.slot())?;
            return Ok((queued, true));
        }
        self.commit(&r)?;
        self.active.insert(r.id.clone());
        Ok((r, true))
    }

    pub(super) fn finish(&mut self, r: Record) -> io::Result<()> {
        if !self.active.remove(&r.id) {
            return Err(io::Error::other("no graph worker"));
        }
        let _guard = self.guard()?;
        self.commit(&r)
    }
}

// Manual, offline only. Restoring a report never submits a runtime job.
use io::Read;
use wex_sp_parity::{
    graph,
    tasks::Store,
    vault::{disjoint_dirs, Vault},
};
const SCHEMA: &str = "graph-archive-v1";
const LIMIT: u64 = 4 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Archive {
    schema: String,
    project: String,
    task: Record,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid graph archive")
}

fn valid(id: &str) -> bool {
    crate::http::valid_id(id)
}

impl Archive {
    fn key(&self) -> io::Result<String> {
        let r = &self.task;
        if r.checkpoint.is_some() || self.schema != SCHEMA || !valid(&self.project) || !valid(&r.id) || r.engine != engine_for(&r.snapshot) {
            return Err(invalid());
        }
        let State::Completed(report) = &r.state else {
            return Err(invalid());
        };
        if r.edits.len() > 256 || &run_job(
            &r.snapshot, None, &mut r.edits.clone(), |_, _, _, _, _| {}
        ).map_err(|_| invalid())? != report {
            return Err(invalid());
        }
        Ok(format!("{}.{}", self.project, r.id))
    }
    fn decode(input: impl Read) -> io::Result<Self> {
        let mut bytes = Vec::new();
        input.take(LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > LIMIT {
            return Err(invalid());
        }
        Ok(serde_json::from_slice(&bytes)?)
    }
    fn save(self, root: &Path) -> io::Result<()> {
        let key = self.key()?;
        let bytes = serde_json::to_vec(&self)?;
        if bytes.len() as u64 > LIMIT {
            return Err(invalid());
        }
        let _lock = Vault::open(root)?;
        let dest = root.join(format!("graph.{key}.json"));
        match fs::symlink_metadata(&dest) {
            Ok(m) if m.is_file() && m.len() == bytes.len() as u64 && fs::read(&dest)? == bytes => {
                ()
            }
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "graph archive conflict",
                ))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let tmp = root.join(".graph-archive.tmp");
                match fs::remove_file(&tmp) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                    _ => (),
                }
                let mut file = File::create_new(&tmp)?;
                file.write_all(&bytes)?;
                file.sync_all()?;
                drop(file);
                fs::rename(tmp, dest)?;
            }
            Err(e) => return Err(e),
        }
        File::open(root)?.sync_all()?;
        println!("archived id={key}");
        Ok(())
    }
}

pub(crate) fn archive(runtime: &str, vault: &str, project: &str, id: &str) -> io::Result<()> {
    if !valid(id) || !valid(project) {
        return Err(invalid());
    }
    let (runtime, vault) = disjoint_dirs(runtime, vault)?;
    let tasks = GraphTasks::open(&runtime)?;
    // Direct web runs may never have opened a management store. Keep the
    // existing exclusion when present, but never create a store to export.
    let _lock = match Store::open_existing(&runtime) {
        Ok(store) => Some(store),
        Err(e) if e.kind() == io::ErrorKind::NotFound
            && fs::symlink_metadata(runtime.join(".graph-engine.lock"))?.is_file() => None,
        Err(e) => return Err(e),
    };
    // Only read a published, immutable result, never the active slot.
    let task = {
        let _guard = tasks.guard()?;
        tasks.load(tasks.path(id))?.filter(|r| r.id == id).ok_or_else(invalid)?
    };
    Archive {
        schema: SCHEMA.into(),
        project: project.into(),
        task,
    }
    .save(&vault)
}
pub(crate) fn import(vault: &str) -> io::Result<()> {
    Archive::decode(io::stdin().lock())?.save(Path::new(vault))
}
pub(crate) fn export(vault: &str, key: &str) -> io::Result<()> {
    let (project, id) = key.split_once('.').ok_or_else(invalid)?;
    if !valid(project) || !valid(id) {
        return Err(invalid());
    }
    let _lock = Vault::open(vault)?;
    let path = Path::new(vault).join(format!("graph.{key}.json"));
    if !fs::symlink_metadata(&path)?.is_file() {
        return Err(invalid());
    }
    let archive = Archive::decode(File::open(path)?)?;
    if archive.key()? != key {
        return Err(invalid());
    }
    println!("{}", serde_json::to_string(&archive)?);
    Ok(())
}

#[path = "graph_batch.rs"]
mod batch;
pub(crate) use batch::{batch_command, batch_request};

#[path = "graph_engine.rs"]
mod engine;
pub(crate) use engine::{recover, enqueue, run_engine, run_mode};


#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Saved {
    pub frame: graph::Checkpoint,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    memory: Option<Memory>,
    checksum: u64,
}

// Accidental corruption detection in a trusted local directory, not authentication.
fn checksum(id: &str, snapshot: &str, edits: &[graph::GainEdit], frame: &graph::Checkpoint, memory: Option<&Memory>) -> io::Result<u64> {
    let bytes = if let Some(state) = memory {
        serde_json::to_vec(&("mechanism-checkpoint-v1", PROBE, id, snapshot, edits, frame, state))?
    } else if engine_for(snapshot) == INPUT_GRAPH {
        serde_json::to_vec(&("input-graph-checkpoint-v1", INPUT_GRAPH, id, snapshot, edits, frame))?
    } else if edits.is_empty() {
        serde_json::to_vec(&("pulse-checkpoint-v1", ENGINE, id, snapshot, frame))?
    } else {
        serde_json::to_vec(&("pulse-checkpoint-edited-v1", ENGINE, id, snapshot, edits, frame))?
    };
    Ok(bytes.iter().fold(0xcbf29ce484222325u64, |hash, b| {
        (hash ^ u64::from(*b)).wrapping_mul(0x100000001b3)
    }))
}

impl Record {
    pub(super) fn is_input_graph(&self) -> bool { self.engine == INPUT_GRAPH }

    pub(super) fn is_probe(&self) -> bool { self.engine == PROBE }

    fn save_frame(&mut self, frame: graph::Checkpoint, state: Option<&Memory>) -> io::Result<()> {
        let checksum = checksum(&self.id, &self.snapshot, &self.edits, &frame, state)?;
        self.checkpoint = Some(Saved { frame, checksum, memory: state.cloned() });
        Ok(())
    }

    fn check_frame(&self) -> io::Result<()> {
        if let Some(saved) = &self.checkpoint {
            if self.is_probe() != saved.memory.is_some() || checksum(&self.id, &self.snapshot, &self.edits, &saved.frame, saved.memory.as_ref())? != saved.checksum {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid graph checkpoint"));
            }
        }
        Ok(())
    }
}
