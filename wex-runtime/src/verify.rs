//! A verification checkpoint records only a validated prefix, never engine state.
use super::*;

const INITIAL: u64 = 0xcbf29ce484222325;

// Preserve the exact v1 byte stream without allocating another serialized report.
struct Digest(u64);

impl Write for Digest {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x100000001b3);
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}

fn digest(seed: u64, value: &impl Serialize) -> io::Result<u64> {
    let mut writer = Digest(seed);
    serde_json::to_writer(&mut writer, value)?;
    Ok(writer.0)
}

#[test]
fn streaming_digest_matches_v1() {
    let row = json!({"id":"sample", "signals":[0.25, -1.5, 0.0], "label":"样例"});
    let old = serde_json::to_vec(&row).unwrap().into_iter().fold(17u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    });
    assert_eq!(digest(17, &row).unwrap(), old);
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Progress {
    plan: u64,
    selection: Option<u64>,
    scanned: u64,
    verified: u64,
    prefix: u64,
    checksum: u64,
}

impl Progress {
    fn checksum(&self, session: &str) -> io::Result<u64> {
        digest(INITIAL, &("verify-v1", session, self.plan, self.selection,
                          self.scanned, self.verified, self.prefix))
    }

    fn load(path: &Path, session: &str, plan: u64, total: u64) -> io::Result<Option<Self>> {
        match fs::symlink_metadata(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
            Ok(m) if m.is_file() && m.len() <= 4096 => (),
            _ => return Err(io::Error::other("invalid verification checkpoint file")),
        }
        let p: Self = serde_json::from_slice(&fs::read(path)?)?;
        if p.plan != plan || p.scanned > total || p.verified > p.scanned
            || p.checksum != p.checksum(session)? {
            return Err(io::Error::other("damaged checkpoint or different plan"));
        }
        Ok(Some(p))
    }

    fn publish(&mut self, root: &Path, path: &Path, session: &str) -> io::Result<()> {
        self.checksum = self.checksum(session)?;
        let tmp = path.with_extension("tmp");
        match fs::remove_file(&tmp) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => (),
        }
        let mut file = File::create_new(&tmp)?;
        file.write_all(&serde_json::to_vec(self)?)?;
        file.sync_all()?;
        crate::platform::rename(tmp, path)?;
        crate::platform::sync_dir(root)
    }

    fn summary(&self, id: &str, session: &str, total: u64, now: u64) -> Value {
        json!({"id":id, "session":session, "selected_only":self.selection.is_some(),
               "total":total, "scanned":self.scanned, "verified":self.verified,
               "replayed_now":now, "finished":self.scanned == total})
    }
}

pub(crate) fn command(dir: &str, op: &str, id: &str, session: &str,
                      args: &[String]) -> io::Result<()> {
    check_id(session)?;
    let options = Options::parse(op, args)?;
    let every = options.checkpoint_every.unwrap_or(1);
    let limit = match options.positional {
        Some(raw) => raw.parse::<u64>().ok().filter(|n| *n > 0)
            .ok_or_else(|| io::Error::other("expected positive scan limit"))?,
        None => u64::MAX,
    };
    let mut source = Results::open(dir, id)?;
    let root = source.tasks.root.clone();
    let path = root.join(format!(".research-verify-{session}.json"));
    let plan = source.plan.digest(id)?;
    if op == "research-verify-status" {
        let p = Progress::load(&path, session, plan, source.total)?
            .ok_or_else(|| io::Error::other("no saved verification progress"))?;
        return writeln!(io::stdout().lock(), "{}", p.summary(id, session, source.total, 0));
    }
    let query = if op == "research-verify-selected" {
        Some(Selection::read(&source.plan.base)?)
    } else { None };
    let selection = query.as_ref().map(|q| digest(INITIAL, q)).transpose()?;

    // Use a separate session lock so status readers and the engine can proceed.
    let lock_path = path.with_extension("lock");
    match fs::symlink_metadata(&lock_path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
        Ok(m) if m.is_file() => (),
        _ => return Err(io::Error::other("invalid verification lock")),
    }
    let lock = fs::OpenOptions::new().create(true).truncate(false).write(true).open(lock_path)?;
    match lock.try_lock() {
        Ok(()) => (),
        Err(fs::TryLockError::WouldBlock) => return Err(io::Error::other("verification session busy")),
        Err(fs::TryLockError::Error(e)) => return Err(e),
    }
    let mut p = Progress::load(&path, session, plan, source.total)?.unwrap_or(Progress {
        plan, selection, scanned: 0, verified: 0, prefix: INITIAL, checksum: 0,
    });
    if p.selection != selection {
        return Err(io::Error::other("different selection; use another session"));
    }

    // Re-read even unselected records: a changed trace could change membership.
    let mut prefix = INITIAL;
    for index in 0..p.scanned {
        prefix = digest(prefix, &source.completed(index)?)?;
    }
    if prefix != p.prefix {
        return Err(io::Error::other("previously scanned results changed"));
    }
    let end = source.total.min(p.scanned.saturating_add(limit));
    let mut now = 0u64;
    let mut saved = p.scanned;
    for index in p.scanned..end {
        let mut record = source.completed(index)?;
        let next = digest(p.prefix, &record)?;
        let selected = match &query {
            None => true,
            Some(q) => q.matches(&export_record(&record, index, &json!("completed"))?)?,
        };
        if selected {
            let row = verify_record(&mut record, index)?;
            if row["verified"] != true {
                return Err(io::Error::other(format!("replay mismatch: {row}")));
            }
            p.verified += 1;
            now += 1;
        }
        p.prefix = next;
        p.scanned += 1;
        // Count scanned rows, including non-matches. A bounded invocation
        // always commits its final partial group before reporting success.
        if p.scanned - saved == every || p.scanned == end {
            p.publish(&root, &path, session)?;
            saved = p.scanned;
            if options.progress {
                writeln!(io::stderr().lock(), "{}", p.summary(id, session, source.total, now))?;
            }
        }
    }
    writeln!(io::stdout().lock(), "{}", p.summary(id, session, source.total, now))
}
