//! Explicit, separate, report-only archive for the synthetic three-cell task.
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use crate::tasks::{validate_id, Store};

const SCHEMA: &str = "wex-archive/1";
const ENGINE: &str = "three-cell-chain/1";
const MAX_BYTES: u64 = 16 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Archive {
    schema: String,
    archive_id: String,
    project: String,
    task_id: String,
    platform: String,
    platform_version: String,
    engine: String,
    evidence: String,
    input: Input,
    result: Report,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    cells: [String; 3],
    edges: [[String; 2]; 2],
    seed: u32,
    rounds: u32,
    input_mode: String,
    amount: u32,
    gain: u32,
    route: String,
    retain: u32,
    threshold: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    round: u32,
    rng_seed: u32,
    // Decimal strings avoid loss in JSON readers that round numbers differently.
    cells: [String; 3],
    output: String,
    active: usize,
    first_output: Option<u32>,
    peak: String,
}

fn fault(kind: io::ErrorKind, msg: &'static str) -> io::Error {
    io::Error::new(kind, msg)
}

fn bad() -> io::Error {
    fault(io::ErrorKind::InvalidData, "invalid synthetic archive")
}

fn key(project: &str, task: &str) -> io::Result<String> {
    validate_id(project)?;
    validate_id(task)?;
    // Length-prefix the project to make delimiter-containing names unambiguous.
    Ok(format!("{}-{project}-{task}", project.len()))
}

fn input(seed: u32) -> Input {
    Input {
        cells: ["A", "B", "C"].map(str::to_owned),
        edges: [["A", "B"], ["B", "C"]].map(|edge| edge.map(str::to_owned)),
        seed,
        rounds: 6,
        input_mode: "random".into(),
        amount: 1,
        gain: 1,
        route: "split".into(),
        retain: 0,
        threshold: 0,
    }
}

impl Archive {
    pub fn id(&self) -> &str { &self.archive_id }

    /// Bounded read and schema/shape validation only, not replay or a checksum.
    pub fn decode(reader: impl Read) -> io::Result<Self> {
        let mut bytes = Vec::new();
        reader.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES { return Err(bad()); }
        let archive: Self = serde_json::from_slice(&bytes).map_err(|_| bad())?;
        if archive.schema != SCHEMA {
            return Err(fault(io::ErrorKind::InvalidData, "unsupported archive schema"));
        }
        archive.validate()?;
        Ok(archive)
    }

    pub fn json(&self) -> io::Result<String> {
        serde_json::to_string_pretty(self).map_err(io::Error::other)
    }

    fn validate(&self) -> io::Result<()> {
        let r = &self.result;
        if self.archive_id != key(&self.project, &self.task_id).map_err(|_| bad())?
            || self.platform != "wex-sp-parity"
            || self.platform_version.is_empty()
            || self.platform_version.len() > 64
            || !self.platform_version.bytes().all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b))
            || self.engine != ENGINE
            || self.evidence != "report-only"
            || self.input != input(self.input.seed)
            || r.round != self.input.rounds
            || !r.first_output.is_some_and(|t| (3..=r.round).contains(&t))
        {
            return Err(bad());
        }
        fn number(v: &str) -> io::Result<f64> {
            let x: f64 = v.parse().map_err(|_| bad())?;
            if !(0.0..1.0).contains(&x) || x.to_string() != v { return Err(bad()); }
            Ok(x)
        }
        let x = [number(&r.cells[0])?, number(&r.cells[1])?, number(&r.cells[2])?];
        if number(&r.output)? != x[2] || number(&r.peak)? < x[2]
            || x.iter().filter(|&&n| n != 0.0).count() != r.active
        {
            return Err(bad());
        }
        Ok(())
    }
}

pub struct Vault {
    root: PathBuf,
    _lock: File,
}

impl Vault {
    /// Operator-controlled local directory; no cloud/local synchronization.
    pub fn open(root: impl AsRef<Path>) -> io::Result<Self> {
        if !cfg!(any(target_os = "linux", windows)) {
            return Err(fault(io::ErrorKind::Unsupported, "Linux or Windows local vault only"));
        }
        let root = fs::canonicalize(root)?;
        if !root.is_dir() {
            return Err(fault(io::ErrorKind::InvalidInput, "vault must be a directory"));
        }
        let lock_path = root.join(".vault.lock");
        match fs::symlink_metadata(&lock_path) {
            Ok(m) if m.is_file() => (),
            Ok(_) => return Err(bad()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let lock = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(lock_path)?;
        lock.try_lock().map_err(|_| fault(io::ErrorKind::WouldBlock, "vault is in use"))?;
        Ok(Self { root, _lock: lock })
    }

    fn path(&self, id: &str) -> io::Result<PathBuf> {
        if id.is_empty() || id.len() > 132 || !id.bytes().all(|b| b.is_ascii_lowercase()
            || b.is_ascii_digit() || b == b'-' || b == b'_')
        {
            return Err(fault(io::ErrorKind::InvalidInput, "invalid archive ID"));
        }
        Ok(self.root.join(format!("{id}.json")))
    }

    pub fn inspect(&self, id: &str) -> io::Result<Archive> {
        let p = self.path(id)?;
        if !fs::symlink_metadata(&p)?.is_file() { return Err(bad()); }
        let r = Archive::decode(File::open(p)?)?;
        if r.id() != id { return Err(bad()); }
        Ok(r)
    }

    fn sync(&self) -> io::Result<()> { crate::platform::sync_dir(&self.root) }

    pub fn import(&mut self, reader: impl Read) -> io::Result<Archive> {
        let record = Archive::decode(reader)?;
        self.save(record)
    }

    fn save(&mut self, record: Archive) -> io::Result<Archive> {
        record.validate()?;
        let path = self.path(record.id())?;
        match self.inspect(record.id()) {
            Ok(existing) if existing == record => {
                self.sync()?;
                return Ok(existing);
            }
            Ok(_) => return Err(fault(io::ErrorKind::AlreadyExists, "archive ID already has different content")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let temp = self.root.join(".archive-write.tmp");
        match fs::remove_file(&temp) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        {
            let mut f = OpenOptions::new().write(true).create_new(true).open(&temp)?;
            writeln!(f, "{}", record.json()?)?;
            f.sync_all()?;
        }
        crate::platform::rename(temp, path)?;
        self.sync().map_err(|_| fault(io::ErrorKind::Other, "vault sync failed; archive receipt unconfirmed"))?;
        Ok(record)
    }
}

/// Checks directory separation before either lock file could be created.
pub fn disjoint_dirs(runtime: impl AsRef<Path>, vault: impl AsRef<Path>) -> io::Result<(PathBuf, PathBuf)> {
    let runtime = fs::canonicalize(runtime)?;
    let vault = fs::canonicalize(vault)?;
    if !runtime.is_dir() || !vault.is_dir() || runtime.starts_with(&vault) || vault.starts_with(&runtime) {
        return Err(fault(io::ErrorKind::InvalidInput, "task and vault directories must be disjoint"));
    }
    Ok((runtime, vault))
}

pub fn archive_completed(
    runtime: impl AsRef<Path>, vault: impl AsRef<Path>, project: &str, task_id: &str,
) -> io::Result<Archive> {
    let (runtime, vault) = disjoint_dirs(runtime, vault)?;
    let store = Store::open_existing(runtime)?;
    Vault::open(vault)?.archive_from(&store, project, task_id)
}

impl Vault {
pub fn archive_from(&mut self, runtime: &Store, project: &str, task_id: &str) -> io::Result<Archive> {
    let id = key(project, task_id)?;
    disjoint_dirs(runtime.directory(), &self.root)?;
    let task = runtime.status(task_id)?;
    let Some(result) = task.result() else {
        return Err(fault(io::ErrorKind::InvalidInput, "only completed tasks can be archived"));
    };
    let state = result.value;
    let record = Archive {
        schema: SCHEMA.into(), archive_id: id, project: project.to_owned(),
        task_id: result.reference.task_id.to_owned(), platform: "wex-sp-parity".into(),
        platform_version: env!("CARGO_PKG_VERSION").into(), engine: ENGINE.into(), evidence: "report-only".into(),
        input: input(task.seed),
        result: Report {
            round: state.round, rng_seed: state.seed, cells: state.cells.map(|x| x.to_string()),
            output: state.output().to_string(), active: state.active(), first_output: state.first_output,
            peak: state.peak.to_string(),
        },
    };
    self.save(record)
}
}
