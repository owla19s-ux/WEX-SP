# Independent graph runner (Linux prototype)

Use a new, trusted local directory for each experiment set. Keep it separate
from the archive directory. Use the same binary version for both processes.
This mode uses local files and advisory locking. It adds no network listener
to the engine. The existing serve command still runs new jobs in-process.

Build with cargo build --locked. Run these commands from wex-server in
separate terminals, with RUN pointing to the same existing directory.

    target/debug/wex-sp-parity "$RUN" graph-engine 20
    target/debug/wex-sp-parity "$RUN" serve-engine 0

The optional delay is milliseconds between rounds (0 to 1000, default 0).
The server prints a loopback origin and uses the existing demo graph routes.
PUT returns 202 on durable enqueue, even when the engine is offline. Status
is pending with phase queued or running. Running progress is sampled and
does not represent a resumable checkpoint. GET result returns the existing
fixed-pulse report. The server receives one terminal notice per task in
.graph-received, including notices left in .graph-outbox while offline.

Without the server, enqueue a normalized fixed-pulse-v1 job with

    target/debug/wex-sp-parity "$RUN" graph-submit trial < pulse.json

The engine polls one durable slot. Reuse the same ID and identical input
bytes for retries. A different input conflicts. A second distinct job must
wait for the slot to clear. The server can exit during execution. If the
engine exits mid-run, restart it to finalize the interruption and release
the slot. It never replays a claimed job automatically. A queued job that
has never started remains eligible. Stop the server before using the
existing offline graph-archive command. The engine can remain running.

Run cargo test --locked --offline after fetching dependencies. Linux tests
require Python 3. The independent test uses a synthetic five-board chain,
terminates real processes, checks reconnect, completed report equivalence,
offline receipts, clean archive restore, and interrupted job handling.
This does not test Windows, browser control, or live graph editing.
