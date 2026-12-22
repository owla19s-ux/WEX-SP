//! Read-only full-plan projections. No work is admitted or simulated here.
use super::*;
use std::collections::HashMap;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Measurement {
    cases: u64,
    elapsed_us: u64,
    records: u64,
    manifest: u64,
}

// Measurement is optional. Accounting errors must not invalidate a published batch.
#[cfg(any(target_os = "linux", windows))]
pub(super) fn measure(tasks: &GraphTasks, batch: &str, cases: u64,
                      elapsed: std::time::Duration) -> Option<Measurement> {
    let allocated = |path: PathBuf| {
        let m = fs::symlink_metadata(&path).ok()?;
        if !m.is_file() { return None; }
        crate::platform::allocated(&path, &m).ok()
    };
    let mut records = 0u64;
    for n in 1..=cases {
        records = records.checked_add(allocated(tasks.path(&format!("{batch}-{n:02}")))?)?;
    }
    Some(Measurement {
        cases, elapsed_us: elapsed.as_micros().try_into().ok()?, records,
        manifest: allocated(tasks.finished_batch(batch))?,
    })
}

#[cfg(not(any(target_os = "linux", windows)))]
pub(super) fn measure(_: &GraphTasks, _: &str, _: u64, _: std::time::Duration) -> Option<Measurement> {
    None
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Event {
    id: String,
    batch_id: String,
    plan_checksum: String,
    total: u64,
    submitted: u64,
    completed: u64,
    failed: u64,
    interrupted: u64,
    finished: bool,
    batches_now: u64,
    measurement: Measurement,
}

fn invalid_sample() -> io::Error {
    io::Error::other("expected unique successful fresh batch progress for this plan")
}

fn samples() -> io::Result<HashMap<String, Vec<Event>>> {
    let mut bytes = Vec::new();
    io::stdin().take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT { return Err(invalid_sample()); }
    let mut groups: HashMap<String, Vec<Event>> = HashMap::new();
    let mut seen = HashSet::new();
    for line in bytes.split(|b| *b == b'\n').filter(|s| !s.is_empty()) {
        let event: Event = serde_json::from_slice(line)?;
        if !seen.insert(event.batch_id.clone()) { return Err(invalid_sample()); }
        groups.entry(event.id.clone()).or_default().push(event);
    }
    if groups.is_empty() { return Err(invalid_sample()); }
    Ok(groups)
}

fn overflow() -> io::Error { io::Error::other("resource estimate exceeds integer range") }

fn add(a: u64, b: u64) -> io::Result<u64> { a.checked_add(b).ok_or_else(overflow) }
fn mul(a: u64, b: u64) -> io::Result<u64> { a.checked_mul(b).ok_or_else(overflow) }

fn project(bytes: u64, count: u64, sampled: u64) -> io::Result<u64> {
    (u128::from(bytes) * u128::from(count)).div_ceil(u128::from(sampled))
        .try_into().map_err(|_| overflow())
}

#[derive(Default, Serialize)]
struct Budget {
    cases: u64,
    batches: u64,
    rounds: u64,
    observed_values: u64,
    disk_allowance_bytes: u64,
    sample_cases: u64,
    estimated_seconds: Option<f64>,
    estimated_allocated_bytes: Option<u64>,
}

impl Budget {
    fn for_plan(id: &str, checksum: u64, plan: &Plan, events: &[Event]) -> io::Result<Self> {
        let cases = plan.count()?;
        let batches = cases.div_ceil(plan.batch_size);
        let rounds = mul(cases, plan.base["rounds"].as_u64().ok_or_else(bad)?)?;
        let observers = plan.base["observers"].as_array().ok_or_else(bad)?.len() as u64;
        let mut result = Self {
            cases, batches, rounds, observed_values: mul(rounds, observers)?,
            disk_allowance_bytes: mul(add(cases, batches)?, LIMIT)?,
            ..Self::default()
        };
        if events.is_empty() { return Ok(result); }
        let (mut elapsed, mut records, mut manifests) = (0, 0, 0);
        for event in events {
            let m = &event.measurement;
            let start = event.submitted.checked_sub(m.cases).ok_or_else(invalid_sample)?;
            if event.plan_checksum != checksum.to_string() || event.total != cases
                || start >= cases || start % plan.batch_size != 0
                || m.cases != plan.batch_size.min(cases - start)
                || event.batch_id != format!("{id}-{start}") || event.failed != 0
                || event.interrupted != 0 || event.completed != event.submitted
                || event.finished != (event.submitted == cases) || event.batches_now == 0
                || m.elapsed_us == 0 {
                return Err(invalid_sample());
            }
            result.sample_cases = add(result.sample_cases, m.cases)?;
            elapsed = add(elapsed, m.elapsed_us)?;
            records = add(records, m.records)?;
            manifests = add(manifests, m.manifest)?;
        }
        result.estimated_seconds = Some(elapsed as f64 / 1e6 * cases as f64 / result.sample_cases as f64);
        result.estimated_allocated_bytes = Some(add(
            project(records, cases, result.sample_cases)?,
            project(manifests, batches, events.len() as u64)?,
        )?);
        Ok(result)
    }

    fn accumulate(&mut self, p: &Self) -> io::Result<()> {
        self.cases = add(self.cases, p.cases)?;
        self.batches = add(self.batches, p.batches)?;
        self.rounds = add(self.rounds, p.rounds)?;
        self.observed_values = add(self.observed_values, p.observed_values)?;
        self.disk_allowance_bytes = add(self.disk_allowance_bytes, p.disk_allowance_bytes)?;
        self.sample_cases = add(self.sample_cases, p.sample_cases)?;
        self.estimated_seconds = self.estimated_seconds.zip(p.estimated_seconds).map(|(a,b)| a+b);
        self.estimated_allocated_bytes = self.estimated_allocated_bytes.zip(p.estimated_allocated_bytes)
            .map(|(a,b)| add(a,b)).transpose()?;
        Ok(())
    }
}

pub(super) fn report(tasks: &GraphTasks, id: &str, members: Vec<(String,u64)>, calibrated: bool)
    -> io::Result<()>
{
    let mut inputs = if calibrated { samples()? } else { HashMap::new() };
    let mut plans = Vec::new();
    let mut total = Budget {
        estimated_seconds: Some(0.0), estimated_allocated_bytes: Some(0), ..Budget::default()
    };
    for (name, checksum) in members {
        let plan = open_plan(tasks, &name, false)?;
        if plan.digest(&name)? != checksum { return Err(invalid_sample()); }
        let events = inputs.remove(&name).unwrap_or_default();
        let budget = Budget::for_plan(&name, checksum, &plan, &events)?;
        total.accumulate(&budget)?;
        let mut row = json!(budget);
        row["id"] = json!(name);
        row["batch_size"] = json!(plan.batch_size);
        plans.push(row);
    }
    if !inputs.is_empty() { return Err(invalid_sample()); }
    let mut result = json!(total);
    result["available_bytes"] = json!(space::available(&tasks.root)?);
    result["working_allowance_bytes"] = json!(2 * LIMIT);
    result["id"] = json!(id);
    result["plans"] = json!(plans);
    writeln!(io::stdout().lock(), "{result}")
}
