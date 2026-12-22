//! Ordered offline plans. Only the immutable order and input identities are
//! persisted here. Batch and task records remain the sole progress source.
use super::*;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    plans: Vec<String>,
    budget: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Queue {
    definition: Definition,
    checksums: Vec<u64>,
    checksum: u64,
}

fn conflict() -> io::Error {
    io::Error::other("queue identity, budget or plan mismatch")
}

impl Queue {
    fn bind(tasks: &GraphTasks, id: &str, definition: Definition) -> io::Result<Self> {
        if definition.plans.is_empty() { return Err(conflict()); }
        let mut seen = HashSet::new();
        let mut checksums = Vec::new();
        let mut total = 0u64;
        for name in &definition.plans {
            check_id(name)?;
            if !seen.insert(name) { return Err(io::Error::other("duplicate plan ID")); }
            let plan = open_plan(tasks, name, false)
                .map_err(|e| io::Error::new(e.kind(), format!("plan {name}: {e}")))?;
            total = total.checked_add(plan.count()?).ok_or_else(conflict)?;
            if total > definition.budget { return Err(conflict()); }
            checksums.push(plan.digest(name)?);
        }
        let bytes = serde_json::to_vec(&("queue-v1", id, &definition, &checksums))?;
        let checksum = bytes.iter().fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
        });
        Ok(Self { definition, checksums, checksum })
    }

    fn open(tasks: &GraphTasks, id: &str, create: bool) -> io::Result<Self> {
        let path = tasks.root.join(format!(".research-queue-{id}.json"));
        let input = if create {
            let mut bytes = Vec::new();
            io::stdin().take(graph::MAX_CONFIG_BYTES as u64 + 1).read_to_end(&mut bytes)?;
            if bytes.len() > graph::MAX_CONFIG_BYTES { return Err(conflict()); }
            let q = Self::bind(tasks, id, serde_json::from_slice(&bytes)?)?;
            let data = serde_json::to_vec(&q)?;
            if data.len() as u64 > LIMIT { return Err(conflict()); }
            Some(data)
        } else { None };

        let data = {
            let _guard = tasks.guard()?;
            match fs::symlink_metadata(&path) {
                Ok(m) if m.is_file() && m.len() <= LIMIT => {
                    let old = fs::read(&path)?;
                    if input.is_some_and(|new| new != old) { return Err(conflict()); }
                    old
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    let Some(data) = input else { return Err(e) };
                    let tmp = tasks.root.join(".research-queue.tmp");
                    match fs::remove_file(&tmp) {
                        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                        _ => (),
                    }
                    let mut file = File::create_new(&tmp)?;
                    file.write_all(&data)?;
                    file.sync_all()?;
                    crate::platform::rename(tmp, &path)?;
                    crate::platform::sync_dir(&tasks.root)?;
                    data
                }
                Err(e) => return Err(e),
                _ => return Err(conflict()),
            }
        };
        // Do not hold the directory guard across open_plan's own transaction.
        let stored: Self = serde_json::from_slice(&data)?;
        let current = Self::bind(tasks, id, stored.definition)?;
        if current.checksum != stored.checksum || current.checksums != stored.checksums {
            return Err(conflict());
        }
        Ok(current)
    }
}

pub(crate) fn command(dir: &str, op: &str, id: &str, args: &[String]) -> io::Result<()> {
    check_id(id)?;
    let mut options = Options::parse("research-local", args)?;
    let tasks = GraphTasks::open(Path::new(dir))?;
    let queue = Queue::open(&tasks, id, op == "research-queue-create")?;
    let run = op == "research-queue-run";
    let local = if run { Some(engine::LocalEngine::open(&tasks)?) } else { None };
    let mut remaining = options.batches.unwrap_or(u64::MAX);
    let mut summaries = Vec::new();
    let mut blocked = false;
    for (name, expected) in queue.definition.plans.iter().zip(queue.checksums) {
        let plan = open_plan(&tasks, name, false)?;
        if plan.digest(name)? != expected { return Err(conflict()); }
        let active = run && remaining > 0 && !blocked;
        let action = if active { op } else { "research-status" };
        options.batches = Some(remaining);
        let (summary, drained) = process(&tasks, action, name, &plan, &options,
            if active { local.as_ref() } else { None })
            .map_err(|e| io::Error::new(e.kind(), format!("plan {name}: {e}")))?;
        remaining -= drained;
        blocked |= summary.failed > 0 || summary.interrupted > 0;
        summaries.push(summary);
    }

    let result = json!({
        "id":id, "total":summaries.iter().map(|p| p.total).sum::<u64>(),
        "completed":summaries.iter().map(|p| p.completed).sum::<u64>(),
        "failed":summaries.iter().map(|p| p.failed).sum::<u64>(),
        "interrupted":summaries.iter().map(|p| p.interrupted).sum::<u64>(),
        "finished":summaries.iter().all(|p| p.finished), "blocked":blocked, "plans":summaries
    });
    writeln!(io::stdout().lock(), "{result}")?;
    if run && blocked {
        return Err(io::Error::other("queue blocked by failed or interrupted results"));
    }
    Ok(())
}

pub(crate) fn estimate_command(dir: &str, op: &str, id: &str, args: &[String]) -> io::Result<()> {
    check_id(id)?;
    let calibrated = match args {
        [] => false,
        [flag] if flag == "--from-progress" => true,
        _ => return Err(io::Error::other("expected optional --from-progress")),
    };
    let tasks = GraphTasks::open(Path::new(dir))?;
    let members = if op == "research-queue-estimate" {
        let queue = Queue::open(&tasks, id, false)?;
        queue.definition.plans.into_iter().zip(queue.checksums).collect::<Vec<_>>()
    } else {
        vec![(id.to_owned(), open_plan(&tasks, id, false)?.digest(id)?)]
    };
    estimate::report(&tasks, id, members, calibrated)
}
