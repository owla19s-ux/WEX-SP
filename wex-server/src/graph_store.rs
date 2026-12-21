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
const MAX_ACTIVE: usize = 8;

#[derive(Serialize, Deserialize)]
pub(super) enum State {
    Pending,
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
}

pub(crate) struct GraphTasks {
    root: PathBuf,
    active: HashSet<String>,
}

impl GraphTasks {
    pub(crate) fn open(dir: &Path) -> io::Result<Self> {
        Ok(Self {
            root: dir.canonicalize()?,
            active: HashSet::new(),
        })
    }

    // All callers validate task IDs before entering this module.
    fn path(&self, id: &str) -> PathBuf {
        self.root.join(format!("graph-v1-{id}.json"))
    }

    fn commit(&self, r: &Record) -> io::Result<()> {
        let tmp = self.root.join(".graph-write.tmp");
        match fs::remove_file(&tmp) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let mut f = File::create_new(&tmp)?;
        f.write_all(&serde_json::to_vec(r)?)?;
        f.sync_all()?;
        fs::rename(tmp, self.path(&r.id))?;
        File::open(&self.root)?.sync_all()
    }

    pub(super) fn read(&self, id: &str) -> io::Result<Option<Record>> {
        let path = self.path(id);
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
            Ok(m) if m.is_file() && m.len() <= 4 * 1024 * 1024 => (),
            _ => return Err(io::Error::other("invalid graph record")),
        }
        let mut r: Record = serde_json::from_slice(&fs::read(path)?)?;
        if r.id != id || r.engine != ENGINE {
            return Err(io::Error::other("graph identity mismatch"));
        }
        if matches!(r.state, State::Pending) && !self.active.contains(id) {
            r.state = State::Failed("graph_interrupted".into());
        }
        Ok(Some(r))
    }

    pub(super) fn accept(&mut self, id: String, snapshot: String) -> io::Result<(Record, bool)> {
        if let Some(r) = self.read(&id)? {
            if snapshot != r.snapshot {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            File::open(&self.root)?.sync_all()?;
            return Ok((r, false));
        }
        if self.active.len() >= MAX_ACTIVE {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let r = Record {
            id,
            snapshot,
            engine: ENGINE.into(),
            state: State::Pending,
        };
        self.commit(&r)?;
        self.active.insert(r.id.clone());
        Ok((r, true))
    }

    pub(super) fn finish(&mut self, r: Record) -> io::Result<()> {
        if !self.active.remove(&r.id) {
            return Err(io::Error::other("no graph worker"));
        }
        self.commit(&r)
    }
}
