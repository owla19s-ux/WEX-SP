mod http;

use std::io;
use std::path::Path;

use wex_sp_parity::tasks::{Status, Store, Task};
use wex_sp_parity::vault::{archive_completed, Vault};

const USAGE: &str = "usage: wex-sp-parity STORE_DIR submit REQUEST_ID SEED | status REQUEST_ID | run REQUEST_ID | serve [PORT [VAULT_DIR]]\n       wex-sp-parity VAULT_DIR archive RUNTIME_DIR PROJECT TASK_ID | inspect ARCHIVE_ID | export ARCHIVE_ID | import";

fn print_task(task: Task) {
    let status = match &task.status {
        Status::Pending => "pending",
        Status::Interrupted => "interrupted",
        Status::Completed(_) => "completed",
    };
    println!("id={} seed={} status={status}", task.id, task.seed);
    if let Status::Completed(state) = task.status {
        println!("round={} rng_seed={} output={} active={} first={:?} peak={} cells={:?}",
            state.round, state.seed, state.output(), state.active(),
            state.first_output, state.peak, state.cells);
    }
}

fn run() -> io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, USAGE);
    match args.as_slice() {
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
