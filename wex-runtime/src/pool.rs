//! Explicit parallelism across isolated local stores. Each store still uses
//! the ordinary engine lease, ordered single slot and recovery protocol.
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pool {
    jobs: Vec<Job>,
    budget: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Job {
    directory: String,
    plan: String,
}

pub(crate) fn command(dir: &str, workers: &str, floor: Option<&str>) -> io::Result<()> {
    let workers = workers.parse::<usize>().ok().filter(|n| (1..=8).contains(n))
        .ok_or_else(|| io::Error::other("expected 1 to 8 workers"))?;
    let root = Path::new(dir).canonicalize()?;
    let mut bytes = Vec::new();
    io::stdin().take(graph::MAX_CONFIG_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > graph::MAX_CONFIG_BYTES { return Err(bad()); }
    let pool: Pool = serde_json::from_slice(&bytes)?;
    if pool.jobs.is_empty() { return Err(io::Error::other("empty pool")); }
    let width = workers.min(pool.jobs.len());
    // Allow for one concurrent maximum batch in every other worker.
    let reserve = floor.map(|raw| -> io::Result<String> {
        let bytes = space::parse_mib(raw)?.checked_add((width - 1) as u64 * 67 * LIMIT)
            .ok_or_else(bad)?;
        Ok((bytes / (1024 * 1024)).to_string())
    }).transpose()?;
    let options = Options { positional: reserve.as_deref(), ..Options::default() };
    let mut total = 0u64;
    let mut members = Vec::new();
    let mut seen = HashSet::new();
    for job in &pool.jobs {
        check_id(&job.plan)?;
        check_id(&job.directory)?;
        let path = root.join(&job.directory);
        if !fs::symlink_metadata(&path)?.is_dir() || !seen.insert(path.clone()) {
            return Err(io::Error::other("expected distinct direct subdirectories"));
        }
        let tasks = GraphTasks::open(&path)?;
        let plan = open_plan(&tasks, &job.plan, false)?;
        total = total.checked_add(plan.count()?).ok_or_else(bad)?;
        if total > pool.budget { return Err(io::Error::other("pool exceeds budget")); }
        members.push((job, tasks, plan.digest(&job.plan)?));
    }

    let mut summaries = Vec::new();
    for wave in members.chunks(width) {
        // Take every lease in this wave before starting any calculation.
        let mut ready = Vec::new();
        for (job, tasks, digest) in wave {
            let engine = engine::LocalEngine::open(tasks)?;
            let plan = open_plan(tasks, &job.plan, false)?;
            if plan.digest(&job.plan)? != *digest { return Err(bad()); }
            ready.push((job, tasks, engine, plan));
        }
        let results = std::thread::scope(|scope| -> io::Result<Vec<Summary>> {
            let mut handles = Vec::new();
            let options = &options;
            for (job, tasks, engine, plan) in &ready {
                let handle = std::thread::Builder::new().spawn_scoped(scope, move || {
                    process(tasks, "research-queue-run", &job.plan, plan, options, Some(engine))
                        .map(|(summary, _)| summary)
                        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", job.directory)))
                })?;
                handles.push(handle);
            }
            handles.into_iter().map(|h| h.join().map_err(|_| io::Error::other("worker panic"))?)
                .collect()
        })?;
        if results.iter().any(|p| !p.finished || p.failed > 0 || p.interrupted > 0) {
            return Err(io::Error::other("pool stopped after incomplete wave; inspect plan status"));
        }
        summaries.extend(results);
    }
    writeln!(io::stdout().lock(), "{}", json!({
        "workers":width,"completed":total,"plans":summaries,
        "directories":pool.jobs.iter().map(|j| &j.directory).collect::<Vec<_>>()
    }))
}
