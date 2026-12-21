mod graph_store;
mod http;

use std::io;
use std::path::Path;

use wex_sp_parity::tasks::{Store, Task};
use wex_sp_parity::vault::{archive_completed, Vault};

const USAGE: &str = "usage: wex-sp-parity STORE_DIR submit REQUEST_ID SEED | status REQUEST_ID | run REQUEST_ID | serve [PORT [VAULT_DIR]]\n       wex-sp-parity VAULT_DIR archive RUNTIME_DIR PROJECT TASK_ID | inspect ARCHIVE_ID | export ARCHIVE_ID | import\n       wex-sp-parity VAULT_DIR graph-archive RUNTIME_DIR PROJECT TASK_ID | graph-export ARCHIVE_ID | graph-import\n       wex-sp-parity STORE_DIR graph-engine [ROUND_MS] | graph-web ROUND_MS | graph-batch ID | graph-batch-status ID | graph-submit ID | graph-recover SOURCE NEW_ID | serve-engine PORT";

fn print_task(task: Task) {
    let receipt = task.receipt();
    println!("id={} seed={} status={}", receipt.task_id, task.seed, receipt.status.as_str());
    if let Some(result) = task.result() {
        let state = result.value;
        println!("round={} rng_seed={} output={} active={} first={:?} peak={} cells={:?}",
            state.round, state.seed, state.output(), state.active(),
            state.first_output, state.peak, state.cells);
    }
}

fn run() -> io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, USAGE);
    match args.as_slice() {
        [dir, op, id] if op == "graph-batch" || op == "graph-batch-status" =>
            return graph_store::batch_command(dir, id, op == "graph-batch-status"),
        [dir, op, source, target] if op == "graph-recover" =>
            return graph_store::recover(dir, source, target),
        [dir, op, ms] if op == "graph-web" =>
            return graph_store::run_mode(dir, ms.parse().map_err(|_| invalid())?, true),
        [dir, op, port] if op == "serve-engine" =>
            return http::serve_mode(Path::new(dir), port.parse().map_err(|_| invalid())?, None, true),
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
        [vault, op, runtime, project, id] if op == "archive" => {
            let record = archive_completed(runtime, vault, project, id)?;
            println!("archived id={}", record.id());
            return Ok(());
        }
        [vault, op, id] if op == "inspect" || op == "export" => {
            println!("{}", Vault::open(vault)?.inspect(id)?.json()?);
            return Ok(());
        }
        [vault, op] if op == "import" => {
            let record = Vault::open(vault)?.import(io::stdin().lock())?;
            println!("archived id={}", record.id());
            return Ok(());
        }
        [dir, op] if op == "serve" => return http::serve(Path::new(dir), 17870, None),
        [dir, op, port] if op == "serve" => return http::serve(
            Path::new(dir), port.parse().map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "port must be a u16"))?, None,
        ),
        [dir, op, port, vault] if op == "serve" => return http::serve(
            Path::new(dir), port.parse().map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "port must be a u16"))?, Some(Path::new(vault)),
        ),
        _ => (),
    }
    let task = match args.as_slice() {
        [dir, op, id, seed] if op == "submit" => {
            let seed = seed.parse().map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "seed must be a u32"))?;
            Store::open(Path::new(dir))?.submit(id, seed)?
        }
        [dir, op, id] if op == "status" => Store::open(Path::new(dir))?.status(id)?,
        [dir, op, id] if op == "run" => Store::open(Path::new(dir))?.execute(id)?,
        _ => return Err(invalid()),
    };
    print_task(task);
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
