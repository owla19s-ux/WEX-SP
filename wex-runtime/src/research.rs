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
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    seed: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    seeds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    parameter_sets: Option<Vec<Value>>,
    budget: u64,
    batch_size: u64,
}

// Keep the original random-v1 serialization (including its checksum).
// A field may be absent, but explicit null is not a domain.
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

fn bad() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid research plan, domain or budget")
}

impl Plan {
    fn count(&self) -> io::Result<u64> {
        let width = match (self.generator.as_str(), self.order.as_str(),
                           self.seed, self.seeds, &self.parameter_sets) {
            ("random-v1", "seed-fastest", Some(seed), Some(n), None)
                if n > 0 && n - 1 <= u64::from(u32::MAX - seed) => n,
            ("grid-v1", "amount-fastest", None, None, Some(sets)) => sets.len() as u64,
            _ => return Err(bad()),
        };
        let count = width.checked_mul(self.amounts.len() as u64).ok_or_else(bad)?;
        if !(1..=64).contains(&self.batch_size) || count == 0 || count > self.budget
            || self.amounts.iter().any(|x| !x.is_finite() || x.abs() > 1_000_000.0)
        {
            return Err(bad());
        }
        Ok(count)
    }

    fn body(&self, start: u64, len: u64) -> io::Result<String> {
        let mut cases = Vec::new();
        for i in start..start + len {
            let case = if let Some(sets) = &self.parameter_sets {
                let n = self.amounts.len() as u64;
                json!({"amount": self.amounts[(i % n) as usize],
                       "parameters": sets[(i / n) as usize]})
            } else {
                let n = self.seeds.ok_or_else(bad)?;
                json!({"seed": u64::from(self.seed.ok_or_else(bad)?) + i % n,
                       "amount": self.amounts[(i / n) as usize]})
            };
            cases.push(case);
        }
        Ok(serde_json::to_string(&json!({"base": self.base, "cases": cases}))?)
    }

    // Validate each distinct parameter group through the engine, without
    // constructing the Cartesian product or running any rounds.
    fn check_domains(&self) -> io::Result<()> {
        if let Some(sets) = &self.parameter_sets {
            for k in 0..sets.len() {
                graph::batch_snapshots(&self.body(k as u64 * self.amounts.len() as u64, 1)?)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
            }
        }
        Ok(())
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
        plan.check_domains()?;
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

pub(crate) fn command(dir: &str, op: &str, id: &str, filter: Option<&str>) -> io::Result<()> {
    if !cfg!(target_os = "linux") || !valid(id) || id.len() > 40 {
        return Err(io::Error::other("expected a Linux research ID of 1 to 40 characters"));
    }
    let export = op == "research-export";
    if !matches!(filter, None | Some("completed" | "failed" | "interrupted")) {
        return Err(io::Error::other("expected completed, failed or interrupted"));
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
        if export && status["finished"] != true {
            return Err(io::Error::other("export requires all batches to finish"));
        }
        if status.is_null() { break; }
        submitted = start + len;
        let done = status["finished"] == true;
        if run && !done {
            std::thread::sleep(std::time::Duration::from_millis(100));
            continue;
        }
        for (offset, case) in status["cases"].as_array().ok_or_else(bad)?.iter().enumerate() {
            if export && (filter.is_none() || filter == case["status"].as_str()) {
                export_case(&tasks, start + offset as u64, case)?;
            }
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
    if export { return Ok(()); }
    println!("{}", json!({"id": id, "total": total, "submitted": submitted,
        "completed": completed, "failed": failed, "interrupted": interrupted,
        "finished": start == total}));
    Ok(())
}

fn export_case(tasks: &GraphTasks, index: u64, case: &Value) -> io::Result<()> {
    let id = case["id"].as_str().ok_or_else(bad)?;
    let record = tasks.read(id)?.ok_or_else(bad)?;
    let snapshot: Value = serde_json::from_str(&record.snapshot)?;
    let mut row = json!({"index": index, "id": id, "snapshot": snapshot,
                         "status": case["status"], "edits": record.edits});
    match record.state {
        State::Completed(report) => {
            let mut stats = Vec::new();
            for obs in report.observations {
                let values = obs.signal;
                if values.is_empty() || values.len() != report.rounds { return Err(bad()); }
                stats.push(json!({
                    "cell": obs.cell,
                    "minimum": values.iter().copied().fold(f64::INFINITY, f64::min),
                    "maximum": values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                    "mean": values.iter().sum::<f64>() / values.len() as f64,
                    "last": values.last(),
                }));
            }
            row["observations"] = json!(stats);
            row["rounds"] = json!(report.rounds);
            row["clipped_values"] = json!(report.clipped_values);
        }
        State::Failed(reason) => row["reason"] = json!(reason),
        _ => return Err(bad()),
    }
    writeln!(io::stdout().lock(), "{row}")
}
