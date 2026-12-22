//! Linux or Windows runtime for graph execution, durable tasks and local archives.
use std::io;
mod platform;

pub mod graph_store;
pub mod tasks;
pub mod vault;

/// Shared CLI dispatch for the standalone runtime and the service compatibility entry point.
pub fn command(args: &[String]) -> io::Result<()> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput,
        "usage: wex-runtime DIR graph-engine [ROUND_MS] | graph-submit ID | graph-result ID | graph-batch ID | graph-batch-status ID | research-create ID | research-pool WORKERS [FREE_MIB] | research-queue-create ID | research-queue-status ID | research-queue-run ID [FREE_MIB] [--batches N] [--progress] | research-estimate ID [--from-progress] | research-queue-estimate ID [--from-progress] | research-space | research-local ID [FREE_MIB] [--batches N] [--progress] | research-local-step ID [FREE_MIB] | research-step ID [FREE_MIB] | research-run ID [FREE_MIB] | research-status ID | research-window ID INDEX | research-export ID [STATUS] | research-select ID | research-replay ID | research-verify ID SESSION [LIMIT] [--checkpoint-every N] [--progress] | research-verify-selected ID SESSION [LIMIT] [--checkpoint-every N] [--progress] | research-verify-status ID SESSION | research-compare ID OTHER_DIR OTHER_ID TOLERANCE | graph-compare LEFT RIGHT TOLERANCE | graph-recover SOURCE TARGET | graph-archive RUNTIME PROJECT ID | graph-export KEY | graph-import");
    match args {
        [dir, op, workers, args @ ..] if op == "research-pool" && args.len() <= 1 =>
            return graph_store::research::pool::command(dir, workers, args.first().map(String::as_str)),
        [dir, op, id, args @ ..] if matches!(op.as_str(), "research-estimate" | "research-queue-estimate") =>
            return graph_store::research::queue::estimate_command(dir, op, id, args),
        [dir, op, id, options @ ..] if op == "research-queue-run" ||
            (matches!(op.as_str(), "research-queue-create" | "research-queue-status") && options.is_empty()) =>
            return graph_store::research::queue::command(dir, op, id, options),
        [dir, op, id, index] if op == "research-window" =>
            return graph_store::research::window(dir, id, index),
        [dir, op] if op == "research-space" =>
            return graph_store::research::space::report(dir),
        [dir, op, id, session, options @ ..] if
            matches!(op.as_str(), "research-verify" | "research-verify-selected")
            || (op == "research-verify-status" && options.is_empty()) =>
            return graph_store::research::verify::command(dir, op, id, session, options),
        [dir, op, id] if op == "research-replay" =>
            return graph_store::research::replay(dir, id),
        [dir, op, id, other, other_id, tolerance] if op == "research-compare" =>
            return graph_store::research::compare_plans(dir, id, other, other_id, tolerance),
        [dir, op, left, right, tolerance] if op == "graph-compare" =>
            return graph_store::research::compare(dir, left, right, tolerance),
        [dir, op, id, options @ ..] if matches!(op.as_str(),
            "research-create" | "research-local" | "research-local-step" | "research-run" |
            "research-step" | "research-status" | "research-select" | "research-export") =>
            return graph_store::research::command(dir, op, id, options),
        [dir, op, id] if op == "graph-batch" || op == "graph-batch-status" =>
            return graph_store::batch_command(dir, id, op == "graph-batch-status"),
        [dir, op, source, target] if op == "graph-recover" =>
            return graph_store::recover(dir, source, target),
        [dir, op, id] if op == "graph-submit" => return graph_store::enqueue(dir, id),
        [dir, op] if op == "graph-engine" => return graph_store::run_engine(dir, 0),
        [dir, op, ms] if op == "graph-engine" =>
            return graph_store::run_engine(dir, ms.parse().map_err(|_| invalid())?),
        [vault, op, runtime, project, id] if op == "graph-archive" => {
            return graph_store::archive(runtime, vault, project, id);
        }
        [vault, op, id] if op == "graph-export" => {
            return graph_store::export(vault, id);
        }
        [vault, op] if op == "graph-import" => {
            return graph_store::import(vault);
        }
        [dir, op, id] if op == "graph-result" => {
            let tasks = graph_store::GraphTasks::open(std::path::Path::new(dir))?;
            let record = tasks.read(id)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
            let graph_store::State::Completed(report) = record.state else {
                return Err(io::Error::other("graph result is not complete"));
            };
            println!("{}", serde_json::to_string(&report)?);
            Ok(())
        }
        _ => Err(invalid()),
    }
}
