//! Immutable sweep definitions. Only engine records establish progress.
use super::*;
use serde_json::{json, Value};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    generator: String,
    order: String,
    base: Value,
    amounts: Vec<f64>,
    seed: u32,
    seeds: u64,
    budget: u64,
    batch_size: u64,
}

fn bad() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid research plan, domain or budget")
}

impl Plan {
    fn count(&self) -> io::Result<u64> {
        let count = self.seeds.checked_mul(self.amounts.len() as u64).ok_or_else(bad)?;
        if self.generator != "random-v1" || self.order != "seed-fastest"
            || !(1..=64).contains(&self.batch_size) || count == 0 || count > self.budget
            || self.seeds - 1 > u64::from(u32::MAX - self.seed)
            || self.amounts.iter().any(|x| !x.is_finite() || x.abs() > 1_000_000.0)
        {
            return Err(bad());
        }
        Ok(count)
    }

    fn body(&self, start: u64, len: u64) -> io::Result<String> {
        let cases: Vec<_> = (start..start + len).map(|i| json!({
            "seed": u64::from(self.seed) + i % self.seeds,
            "amount": self.amounts[(i / self.seeds) as usize],
        })).collect();
        Ok(serde_json::to_string(&json!({"base": self.base, "cases": cases}))?)
    }

    fn digest(&self, id: &str) -> io::Result<u64> {
        let bytes = serde_json::to_vec(&("research-v1", id, self))?;
        Ok(bytes.iter().fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
        }))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    plan: Plan,
    checksum: u64,
}

fn open_plan(tasks: &GraphTasks, id: &str, create: bool) -> io::Result<Plan> {
    let path = tasks.root.join(format!("research-{id}.json"));
    let input = if create {
        let mut bytes = Vec::new();
        io::stdin().take(graph::MAX_CONFIG_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > graph::MAX_CONFIG_BYTES { return Err(bad()); }
        let plan: Plan = serde_json::from_slice(&bytes)?;
        let total = plan.count()?;
        graph::batch_snapshots(&plan.body(0, total.min(plan.batch_size))?)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let checksum = plan.digest(id)?;
        let data = serde_json::to_vec(&Manifest { plan, checksum })?;
        if data.len() as u64 > LIMIT { return Err(bad()); }
        Some(data)
    } else { None };

    let _guard = tasks.guard()?;
    match fs::symlink_metadata(&path) {
        Ok(m) if m.is_file() && m.len() <= LIMIT => {
            let old = fs::read(path)?;
            let stored: Manifest = serde_json::from_slice(&old)?;
            if stored.checksum != stored.plan.digest(id)? { return Err(bad()); }
            if input.is_some_and(|data| data != old) {
                return Err(io::Error::new(io::ErrorKind::AlreadyExists, "research plan identity conflict"));
            }
            Ok(stored.plan)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let Some(data) = input else { return Err(e) };
            let tmp = tasks.root.join(".research.tmp");
            match fs::remove_file(&tmp) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => (),
            }
            let mut file = File::create_new(&tmp)?;
            file.write_all(&data)?;
            file.sync_all()?;
            fs::rename(tmp, path)?;
            File::open(&tasks.root)?.sync_all()?;
            Ok(serde_json::from_slice::<Manifest>(&data)?.plan)
        }
        Err(e) => Err(e),
        _ => Err(bad()),
    }
}

pub(crate) fn command(dir: &str, op: &str, id: &str) -> io::Result<()> {
    if !cfg!(target_os = "linux") || !valid(id) || id.len() > 40 {
        return Err(io::Error::other("expected a Linux research ID of 1 to 40 characters"));
    }
    let tasks = GraphTasks::open(Path::new(dir))?;
    let plan = open_plan(&tasks, id, op == "research-create")?;
    let total = plan.count()?;
    let run = op == "research-run";
    let mut start = 0;
    let mut submitted = 0;
    let (mut completed, mut failed, mut interrupted) = (0u64, 0u64, 0u64);
    while start < total {
        let len = plan.batch_size.min(total - start);
        let body = plan.body(start, len)?;
        let batch_id = format!("{id}-{start}");
        let status = batch::reconcile(&tasks, &batch_id, Some(&body), run || op == "research-step")?;
        if status.is_null() { break; }
        submitted = start + len;
        let done = status["finished"] == true;
        if run && !done {
            std::thread::sleep(std::time::Duration::from_millis(100));
            continue;
        }
        for case in status["cases"].as_array().ok_or_else(bad)? {
            match case["status"].as_str() {
                Some("completed") => completed += 1,
                Some("failed") => failed += 1,
                Some("interrupted") => interrupted += 1,
                Some("running" | "queued") if !done => (),
                _ => return Err(io::Error::other("unexpected research task state")),
            }
        }
        if !done { break; }
        start = submitted;
    }
    println!("{}", json!({"id": id, "total": total, "submitted": submitted,
        "completed": completed, "failed": failed, "interrupted": interrupted,
        "finished": start == total}));
    Ok(())
}
