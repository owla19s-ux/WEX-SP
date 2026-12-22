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
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    layout: Option<layout::Layout>,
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
    fn edge_masks(&self) -> io::Result<u64> {
        let edges = self.base["edges"].as_array().ok_or_else(bad)?;
        if !(1..=63).contains(&edges.len()) { return Err(bad()); }
        Ok(1u64 << edges.len())
    }

    fn count(&self) -> io::Result<u64> {
        if self.layout.is_some() != (self.generator == "layout-v1") { return Err(bad()); }
        let width = match (self.generator.as_str(), self.order.as_str(),
                           self.seed, self.seeds, &self.parameter_sets) {
            ("layout-v1", "size-then-position", None, None, None) =>
                self.layout.as_ref().ok_or_else(bad)?.width(&self.base)?,
            ("random-v1", "seed-fastest", Some(seed), Some(n), None)
                if n > 0 && n - 1 <= u64::from(u32::MAX - seed) => n,
            ("edges-v1", "mask-fastest", None, None, None) if self.batch_size == 1 =>
                self.edge_masks()?,
            ("edges-v2", "mask-fastest", None, None, None) => self.edge_masks()?,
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

    fn snapshots(&self, start: u64, len: u64) -> io::Result<Vec<String>> {
        if let Some(layout) = &self.layout {
            return layout.snapshots(self, start, len);
        }
        if self.generator == "edges-v1" {
            if len != 1 { return Err(bad()); }
            let masks = self.edge_masks()?;
            let mask = start % masks;
            let mut base = self.base.clone();
            let mut bit = 0;
            base["edges"].as_array_mut().ok_or_else(bad)?.retain(|_| {
                let include = mask & (1u64 << bit) != 0;
                bit += 1;
                include
            });
            let amount = self.amounts[(start / masks) as usize];
            let raw = serde_json::to_string(&json!({"base":base,"cases":[{"amount":amount}]}))?;
            return graph::batch_snapshots(&raw)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e));
        }
        if self.generator == "edges-v2" {
            let masks = self.edge_masks()?;
            let cases: Vec<_> = (start..start + len).map(|i| json!({
                "mask": i % masks, "amount": self.amounts[(i / masks) as usize]
            })).collect();
            let raw = serde_json::to_string(&json!({"base":self.base,"cases":cases}))?;
            return graph::edge_batch_snapshots(&raw)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e));
        }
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
        let raw = serde_json::to_string(&json!({"base": self.base, "cases": cases}))?;
        graph::batch_snapshots(&raw)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
    }

    // Validate each distinct parameter group through the engine, without
    // constructing the Cartesian product or running any rounds.
    fn check_domains(&self) -> io::Result<()> {
        if self.layout.is_some() {
            let raw = serde_json::to_string(&json!({"base":self.base,"cases":[{}]}))?;
            graph::batch_snapshots(&raw).map_err(io::Error::other)?;
        }
        // The first mask has no edges. Validate the complete candidate set too.
        if matches!(self.generator.as_str(), "edges-v1" | "edges-v2") {
            self.snapshots(self.edge_masks()? - 1, 1)?;
        }
        if let Some(sets) = &self.parameter_sets {
            for k in 0..sets.len() {
                self.snapshots(k as u64 * self.amounts.len() as u64, 1)?;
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
        plan.snapshots(0, total.min(plan.batch_size))?;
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
            crate::platform::rename(tmp, path)?;
            crate::platform::sync_dir(&tasks.root)?;
            Ok(serde_json::from_slice::<Manifest>(&data)?.plan)
        }
        Err(e) => Err(e),
        _ => Err(bad()),
    }
}

// A bounded lookup for monitoring. Never infer global completion from one batch.
pub(crate) fn window(dir: &str, id: &str, raw: &str) -> io::Result<()> {
    let source = Results::open(dir, id)?;
    let index = raw.parse::<u64>().ok().filter(|n| *n < source.total)
        .ok_or_else(|| io::Error::other("expected a zero-based index inside the plan"))?;
    let start = index - index % source.plan.batch_size;
    let len = source.plan.batch_size.min(source.total - start);
    let snapshots = source.plan.snapshots(start, len)?;
    let batch_id = format!("{id}-{start}");
    let status = batch::reconcile(&source.tasks, &batch_id, Some(&snapshots), false)?;
    writeln!(io::stdout().lock(), "{}", json!({
        "id": id, "total": source.total, "start": start, "count": len,
        "batch_id": batch_id, "batch": status
    }))
}

#[derive(Default)]
struct Options<'a> {
    positional: Option<&'a str>,
    batches: Option<u64>,
    checkpoint_every: Option<u64>,
    progress: bool,
}

impl<'a> Options<'a> {
    fn parse(op: &str, args: &'a [String]) -> io::Result<Self> {
        let local = matches!(op, "research-local" | "research-local-step");
        let verify = matches!(op, "research-verify" | "research-verify-selected");
        let mut options = Self::default();
        let mut iter = args.iter().map(String::as_str).peekable();
        if local || verify || matches!(op, "research-export" | "research-run" | "research-step") {
            options.positional = iter.next_if(|arg| !arg.starts_with("--"));
        }
        while let Some(flag) = iter.next() {
            match flag {
                "--progress" if (local || verify) && !options.progress => options.progress = true,
                "--batches" if op == "research-local" && options.batches.is_none() => {
                    options.batches = Some(iter.next().and_then(|s| s.parse::<u64>().ok())
                        .filter(|n| *n > 0)
                        .ok_or_else(|| io::Error::other("expected positive batch count"))?);
                }
                "--checkpoint-every" if verify && options.checkpoint_every.is_none() => {
                    options.checkpoint_every = Some(iter.next().and_then(|s| s.parse::<u64>().ok())
                        .filter(|n| (1..=64).contains(n))
                        .ok_or_else(|| io::Error::other("expected checkpoint interval 1 to 64"))?);
                }
                _ => return Err(io::Error::other(format!("unexpected or repeated argument: {flag}"))),
            }
        }
        Ok(options)
    }
}

pub(crate) fn command(dir: &str, op: &str, id: &str, args: &[String]) -> io::Result<()> {
    check_id(id)?;
    let options = Options::parse(op, args)?;
    let tasks = GraphTasks::open(Path::new(dir))?;
    let plan = open_plan(&tasks, id, op == "research-create")?;
    let local = if matches!(op, "research-local" | "research-local-step") {
        Some(engine::LocalEngine::open(&tasks)?)
    } else { None };
    let (summary, _) = process(&tasks, op, id, &plan, &options, local.as_ref())?;
    if !matches!(op, "research-select" | "research-export") {
        writeln!(io::stdout().lock(), "{}", json!(summary))?;
    }
    Ok(())
}

#[derive(Serialize)]
struct Summary {
    id: String,
    total: u64,
    submitted: u64,
    completed: u64,
    failed: u64,
    interrupted: u64,
    finished: bool,
}

fn process(tasks: &GraphTasks, op: &str, id: &str, plan: &Plan, options: &Options<'_>,
           local: Option<&engine::LocalEngine<'_>>) -> io::Result<(Summary, u64)> {
    let (filter, floor) = match op {
        "research-export" => (options.positional, None),
        _ => (None, options.positional.map(space::parse_mib).transpose()?),
    };
    let export = matches!(op, "research-export" | "research-select");
    if !matches!(filter, None | Some("completed" | "failed" | "interrupted")) {
        return Err(io::Error::other("expected completed, failed or interrupted"));
    }
    let total = plan.count()?;
    let selection = if op == "research-select" {
        Some(Selection::read(&plan.base)?)
    } else { None };
    let run = op == "research-run";
    let max_batches = if op == "research-local-step" { 1 } else {
        options.batches.unwrap_or(u64::MAX)
    };
    let mut drained_now = 0u64;
    let mut start = 0;
    let mut submitted = 0;
    let (mut completed, mut failed, mut interrupted) = (0u64, 0u64, 0u64);
    while start < total {
        let started = std::time::Instant::now();
        let len = plan.batch_size.min(total - start);
        let snapshots = plan.snapshots(start, len)?;
        let batch_id = format!("{id}-{start}");
        if export {
            tasks.check_archive(&batch_id, &snapshots)?;
            for (offset, snapshot) in snapshots.iter().enumerate() {
                let case = format!("{batch_id}-{:02}", offset + 1);
                let record = tasks.archived_record(&case, snapshot)?;
                let state = match &record.state {
                    State::Completed(_) => "completed",
                    State::Failed(reason) if reason == "graph_interrupted" => "interrupted",
                    State::Failed(_) => "failed",
                    _ => return Err(bad()),
                };
                if filter.is_some_and(|f| f != state) { continue; }
                let row = export_record(&record, start + offset as u64, &json!(state))?;
                if selection.as_ref().map_or(Ok(true), |s| s.matches(&row))? {
                    writeln!(io::stdout().lock(), "{row}")?;
                }
            }
            start += len;
            continue;
        }
        let submit = local.is_some() || run || op == "research-step";
        // Only new work needs a space check. Never block reconciliation of an
        // already admitted batch, even if the free space has fallen since.
        let mut status = batch::reconcile(&tasks, &batch_id, Some(&snapshots), submit && floor.is_none())?;
        if let Some(bytes) = floor {
            if submit && status.is_null() {
                space::check(&tasks.root, bytes, len)?;
                status = batch::reconcile(&tasks, &batch_id, Some(&snapshots), true)?;
            }
        }
        if status.is_null() { break; }
        let fresh = status["new"] == true;
        let mut drained = false;
        if let Some(engine) = local {
            if status["finished"] != true {
                engine.drain(&batch_id)?;
                status = batch::reconcile(&tasks, &batch_id, Some(&snapshots), false)?;
                if status["finished"] != true {
                    return Err(io::Error::other("local batch did not archive"));
                }
                drained = true;
            }
        }
        submitted = start + len;
        let done = status["finished"] == true;
        if run && !done {
            // A rename publishes completion. Check cheaply between full
            // reconciliations, but never treat existence alone as success.
            for _ in 0..10 {
                std::thread::sleep(std::time::Duration::from_millis(100));
                if tasks.finished_batch(&batch_id).try_exists()? || !tasks.batch_active()? {
                    break;
                }
            }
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
        if drained {
            drained_now += 1;
            if options.progress {
                let measurement = if fresh && failed == 0 && interrupted == 0 {
                    estimate::measure(tasks, &batch_id, len, started.elapsed())
                } else { None };
                writeln!(io::stderr().lock(), "{}", json!({
                    "measurement":measurement, "plan_checksum":plan.digest(id)?.to_string(),
                    "id":id, "batch_id":batch_id, "batches_now":drained_now,
                    "total":total, "submitted":submitted, "completed":completed,
                    "failed":failed, "interrupted":interrupted, "finished":start == total
                }))?;
            }
            if drained_now == max_batches { break; }
        }
        if op == "research-queue-run" && (failed > 0 || interrupted > 0) { break; }
    }
    Ok((Summary { id: id.into(), total, submitted, completed, failed, interrupted,
                  finished: start == total }, drained_now))
}

fn export_record(record: &Record, index: u64, status: &Value) -> io::Result<Value> {
    let id = &record.id;
    let snapshot: Value = serde_json::from_str(&record.snapshot)?;
    let mut row = json!({"index": index, "id": id, "snapshot": snapshot,
                         "status": status, "edits": record.edits});
    match &record.state {
        State::Completed(report) => {
            let mut stats = Vec::new();
            for obs in &report.observations {
                let values = &obs.signal;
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
    Ok(row)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    all: Vec<Condition>,
    #[serde(default, deserialize_with = "present")]
    max_clipped: Option<u64>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Condition {
    cell: String,
    metric: String,
    lower: f64,
    upper: f64,
}

impl Selection {
    fn read(base: &Value) -> io::Result<Self> {
        let mut bytes = Vec::new();
        io::stdin().take(graph::MAX_CONFIG_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > graph::MAX_CONFIG_BYTES {
            return Err(io::Error::other("selection exceeds 256 KiB"));
        }
        let query: Self = serde_json::from_slice(&bytes)?;
        let observers = base["observers"].as_array().ok_or_else(bad)?;
        if !(1..=64).contains(&query.all.len()) {
            return Err(io::Error::other("expected 1 to 64 conditions"));
        }
        for c in &query.all {
            if !observers.iter().any(|v| v.as_str() == Some(c.cell.as_str())) {
                return Err(io::Error::other(format!("unknown observer: {}", c.cell)));
            }
            if !matches!(c.metric.as_str(), "minimum" | "maximum" | "mean" | "last")
                || !c.lower.is_finite() || !c.upper.is_finite() || c.lower > c.upper {
                return Err(io::Error::other("invalid metric or interval"));
            }
        }
        Ok(query)
    }

    fn matches(&self, row: &Value) -> io::Result<bool> {
        if row["status"] != "completed" { return Ok(false); }
        if let Some(limit) = self.max_clipped {
            if row["clipped_values"].as_u64().ok_or_else(bad)? > limit { return Ok(false); }
        }
        let stats = row["observations"].as_array().ok_or_else(bad)?;
        for c in &self.all {
            let value = stats.iter().find(|v| v["cell"].as_str() == Some(c.cell.as_str()))
                .and_then(|v| v[c.metric.as_str()].as_f64())
                .ok_or_else(|| io::Error::other("missing observation statistic"))?;
            if !(c.lower..=c.upper).contains(&value) { return Ok(false); }
        }
        Ok(true)
    }
}

pub(crate) fn compare(dir: &str, left: &str, right: &str, tolerance: &str) -> io::Result<()> {
    let tolerance = parse_tolerance(tolerance)?;
    let tasks = GraphTasks::open(Path::new(dir))?;
    let read = |id: &str| -> io::Result<Report> {
        let record = tasks.read(id)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        match record.state {
            State::Completed(report) => Ok(report),
            _ => Err(io::Error::other("comparison requires completed tasks")),
        }
    };
    let a = read(left)?;
    let b = read(right)?;
    let mut result = compare_reports(&a, &b, tolerance)?;
    result["left"] = json!(left);
    result["right"] = json!(right);
    writeln!(io::stdout().lock(), "{result}")
}

fn compare_reports(a: &Report, b: &Report, tolerance: f64) -> io::Result<Value> {
    let incompatible = || io::Error::other("incompatible rounds or observers");
    if a.rounds == 0 || a.rounds != b.rounds || a.observations.is_empty()
        || a.observations.len() != b.observations.len() {
        return Err(incompatible());
    }
    let mut seen = HashSet::new();
    let mut observations = Vec::new();
    let mut within = true;
    for x in &a.observations {
        let y = b.observations.iter().find(|o| o.cell == x.cell).ok_or_else(incompatible)?;
        if !seen.insert(&x.cell) || x.signal.len() != a.rounds || y.signal.len() != b.rounds {
            return Err(incompatible());
        }
        let mut first = None;
        let mut count = 0usize;
        let mut peak = 0.0_f64;
        for (i, (u, v)) in x.signal.iter().zip(&y.signal).enumerate() {
            let delta = (u - v).abs();
            if !delta.is_finite() { return Err(incompatible()); }
            peak = peak.max(delta);
            if delta > tolerance {
                first.get_or_insert(i + 1);
                count += 1;
            }
        }
        within &= count == 0;
        observations.push(json!({"cell": x.cell, "max_abs_delta": peak,
                                 "first_difference": first, "differing_rounds": count}));
    }
    Ok(json!({"rounds": a.rounds, "tolerance": tolerance, "within_tolerance": within,
              "clipped_values": [a.clipped_values, b.clipped_values], "observations": observations}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_excludes_failures_and_honors_clipping_limit() {
        let query: Selection = serde_json::from_value(json!({
            "all": [{"cell":"x", "metric":"last", "lower":1, "upper":1}],
            "max_clipped": 1
        })).unwrap();
        let mut row = json!({"status":"completed", "clipped_values":1,
                            "observations":[{"cell":"x","last":1}]});
        assert!(query.matches(&row).unwrap());
        row["clipped_values"] = json!(2);
        assert!(!query.matches(&row).unwrap());
        for state in ["failed", "interrupted"] {
            assert!(!query.matches(&json!({"status":state})).unwrap());
        }
    }

    #[test]
    fn align_by_name_and_reject_partial_comparisons() {
        let a = Report { rounds: 2, clipped_values: 0, observations: vec![
            graph::Observation { cell: "x".into(), signal: vec![0., 1.] },
            graph::Observation { cell: "y".into(), signal: vec![1., 0.] },
        ] };
        let mut b = a.clone();
        b.observations.reverse();
        assert_eq!(compare_reports(&a, &b, 0.).unwrap()["within_tolerance"], true);
        b.observations[0].signal[1] = 0.5;
        assert_eq!(compare_reports(&a, &b, 0.1).unwrap()["observations"][1]["first_difference"], 2);
        b.observations[0].cell = "x".into();
        assert!(compare_reports(&a, &b, 0.).is_err());
        b = a.clone();
        b.rounds += 1;
        assert!(compare_reports(&a, &b, 0.).is_err());
    }
}

fn check_id(id: &str) -> io::Result<()> {
    if !cfg!(any(target_os = "linux", windows)) || !valid(id) || id.len() > 40 {
        return Err(io::Error::other("expected a research ID of 1 to 40 characters"));
    }
    Ok(())
}

fn parse_tolerance(tolerance: &str) -> io::Result<f64> {
    tolerance.parse::<f64>().ok()
        .filter(|t| t.is_finite() && *t >= 0.0)
        .ok_or_else(|| io::Error::other("expected finite nonnegative absolute tolerance"))
}

// Keep just one reconciled batch per directory. No lock is held while reading
// another directory, writing output or recomputing a candidate.
struct Results<'a> {
    tasks: GraphTasks,
    id: &'a str,
    plan: Plan,
    total: u64,
    batch: Option<(u64, Vec<String>)>,
}

impl<'a> Results<'a> {
    fn open(dir: &str, id: &'a str) -> io::Result<Self> {
        check_id(id)?;
        let tasks = GraphTasks::open(Path::new(dir))?;
        let plan = open_plan(&tasks, id, false)?;
        let total = plan.count()?;
        Ok(Self { tasks, id, plan, total, batch: None })
    }

    fn completed(&mut self, index: u64) -> io::Result<Record> {
        if index >= self.total {
            return Err(io::Error::other("candidate index outside plan"));
        }
        let offset = index % self.plan.batch_size;
        let start = index - offset;
        let batch_id = format!("{}-{start}", self.id);
        if self.batch.as_ref().map(|b| b.0) != Some(start) {
            let len = self.plan.batch_size.min(self.total - start);
            let snapshots = self.plan.snapshots(start, len)?;
            self.tasks.check_archive(&batch_id, &snapshots)?;
            self.batch = Some((start, snapshots));
        }
        let expected = &self.batch.as_ref().ok_or_else(bad)?.1[offset as usize];
        let id = format!("{batch_id}-{:02}", offset + 1);
        let record = self.tasks.archived_record(&id, expected)?;
        if !matches!(&record.state, State::Completed(_)) {
            return Err(io::Error::other(format!("expected completed task {id}")));
        }
        Ok(record)
    }
}

pub(crate) fn compare_plans(dir: &str, id: &str, other: &str, other_id: &str,
                            tolerance: &str) -> io::Result<()> {
    let tolerance = parse_tolerance(tolerance)?;
    let mut left = Results::open(dir, id)?;
    let mut right = Results::open(other, other_id)?;
    if left.total != right.total {
        return Err(io::Error::other("plans have different case counts"));
    }
    let mut differences = 0u64;
    for index in 0..left.total {
        let a = left.completed(index)?;
        let b = right.completed(index)?;
        let (State::Completed(x), State::Completed(y)) = (&a.state, &b.state) else {
            return Err(bad());
        };
        let mut row = compare_reports(x, y, tolerance)?;
        row["index"] = json!(index);
        row["left"] = json!(a.id);
        row["right"] = json!(b.id);
        row["same_snapshot"] = json!(a.snapshot == b.snapshot);
        row["same_edits"] = json!(json!(a.edits) == json!(b.edits));
        if row["within_tolerance"] != true { differences += 1; }
        writeln!(io::stdout().lock(), "{row}")?;
    }
    eprintln!("{}", json!({"compared": left.total, "outside_tolerance": differences}));
    Ok(())
}

pub(crate) fn replay(dir: &str, id: &str) -> io::Result<()> {
    use std::io::BufRead;
    let mut source = Results::open(dir, id)?;
    let mut input = io::stdin().lock();
    let mut line = Vec::new();
    let mut last = None;
    let mut checked = 0u64;
    let mut mismatches = 0u64;
    loop {
        line.clear();
        if (&mut input).take(LIMIT + 1).read_until(b'\n', &mut line)? == 0 { break; }
        if line.len() as u64 > LIMIT {
            return Err(io::Error::other("candidate line exceeds 4 MiB"));
        }
        let candidate: Value = serde_json::from_slice(&line)?;
        let index = candidate["index"].as_u64().ok_or_else(bad)?;
        if last.is_some_and(|n| index <= n) {
            return Err(io::Error::other("expected strictly increasing candidate indices"));
        }
        last = Some(index);
        let mut record = source.completed(index)?;
        if candidate != export_record(&record, index, &json!("completed"))? {
            return Err(io::Error::other(format!("candidate differs from source at index {index}")));
        }
        let row = verify_record(&mut record, index)?;
        let verified = row["verified"] == true;
        writeln!(io::stdout().lock(), "{row}")?;
        checked += 1;
        if !verified { mismatches += 1; }
    }
    if checked == 0 { return Err(io::Error::other("no candidates supplied")); }
    eprintln!("{}", json!({"checked": checked, "mismatches": mismatches}));
    if mismatches != 0 { return Err(io::Error::other("replay mismatch")); }
    Ok(())
}

fn verify_record(record: &mut Record, index: u64) -> io::Result<Value> {
    let State::Completed(original) = &record.state else { return Err(bad()) };
    if record.edits.len() > 256 || record.checkpoint.is_some() {
        return Err(io::Error::other("invalid replay history"));
    }
    let actual = run_job(&record.snapshot, None, &mut record.edits, |_, _, _, _, _| {})
        .map_err(io::Error::other)?;
    let verified = original == &actual;
    let mut row = compare_reports(original, &actual, 0.0)?;
    row["index"] = json!(index);
    row["id"] = json!(record.id);
    row["verified"] = json!(verified);
    Ok(row)
}

#[path = "verify.rs"]
pub(crate) mod verify;


#[path = "space.rs"]
pub(crate) mod space;


#[path = "queue.rs"]
pub(crate) mod queue;


#[path = "estimate.rs"]
mod estimate;

#[path = "layout.rs"]
mod layout;

#[path = "pool.rs"]
pub(crate) mod pool;
