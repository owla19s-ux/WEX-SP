# Independent graph runner (Linux prototype)

[Linux 离线实验队列与 65 项样例](../docs/research/queue.md)

Use a new, trusted local directory for each experiment set. Keep it separate
from the archive directory. Use the same binary version for both processes.
This mode uses local files and advisory locking. The default graph-engine mode adds no network listener
to the engine. The existing serve command still runs new jobs in-process.

Build both entry points with cargo build --locked -p wex-runtime -p wex-sp-parity. Run these commands from wex-server in
separate terminals, with RUN pointing to the same existing directory.

    target/debug/wex-sp-parity "$RUN" graph-engine 20
    target/debug/wex-sp-parity "$RUN" serve-engine 0

The optional delay is milliseconds between rounds (0 to 1000, default 0).
The server prints a loopback origin and uses the existing demo graph routes.
PUT returns 202 on durable enqueue, even when the engine is offline. Status
is pending with phase queued or running. Running progress and checkpoint_round are separate. GET result returns the existing
fixed-pulse report. The server receives one terminal notice per task in
.graph-received, including notices left in .graph-outbox while offline.

Without the server, enqueue a normalized fixed-pulse-v1 or fixed-pulse-v2 job with

    target/debug/wex-sp-parity "$RUN" graph-submit trial < pulse.json

The engine polls one durable slot. Reuse the same ID and identical input
bytes for retries. A different input conflicts. A second distinct job must
wait for the slot to clear. The server can exit during execution. If the
engine exits mid-run, restart it to finalize the interruption and release
the slot. It never replays a claimed job automatically. A queued job that
has never started remains eligible. Stop the server before using the
existing offline graph-archive command. The engine can remain running.

Run cargo test --locked --offline --workspace after fetching dependencies. Linux tests
require Python 3. The independent test uses a synthetic five-board chain,
terminates real processes, checks reconnect, completed report equivalence,
offline receipts, clean archive restore, and interrupted job handling.
This does not test Windows, browser control, or live graph editing.

## Optional direct engine page

Run graph-web instead of graph-engine, for example

    target/debug/wex-sp-parity "$RUN" graph-web 60

Open /demo/graph under the printed loopback origin. This opt-in process
owns the engine and a graph-only page on an ephemeral 127.0.0.1 port.
There is no management store, vault API, or external bind on this page.
Use a trusted machine and directory. Local native clients are trusted.
The page submits a synthetic 100-cell pulse, remembers the task ID in
this origin, and can also look up an ID manually. Closing the page does
not stop the process. To attach management use serve-engine on the same
directory. Never run two engines for one directory.

A positive round delay (1–1000 ms) enables interactive operation. POST
/demo/v1/graph-tasks/{id}/control with the current control revision and
action pause, step or resume. As on submission use same-origin JSON and
the demo marker. A 202 reserves that revision, poll until the engine
confirms the new phase. A stale revision or invalid transition returns
409. A step finishes exactly one round, then pauses or finishes the task.
Batch mode (zero delay) cannot be controlled. Losing a paused engine interrupts the task. No changes to graph structure
or weights are accepted. Interactive mode persists progress every round,
so use batch mode for throughput measurements.

## Reusing the browser client

In graph-web mode, a same-origin ES module can import graphClient and
pulseSnapshot from /demo/graph-client.js. The client does not depend on
demo controls, store the current task or resubmit on page load.

    const snapshot = pulseSnapshot(input);
    const receipt = await graphClient.submit(id, snapshot);
    const status = await graphClient.status(id);

Map the supported model explicitly before submission. Reject unsupported
mechanisms before conversion. The snapshot builder checks both pulse formats and their
fields and references, copies arrays and edges, and preserves edge order.
It cannot detect semantics already discarded by a caller. Keep the ID and
snapshot together for retries. Use status on reconnect. Only after confirmed
completion call graphClient.result(id). For interactive operations pass
graphClient.control(id, action, status.revision) and refresh on conflict.
This module does not grant remote pages access to the engine.

A graph-web task can also be archived after publication when management
has never started in this runtime. Archive reads the immutable result only.
It neither creates the management lock nor exports an active slot. If a
management process has the store open, stop it before offline archive.

## Explicit continuation after interruption

In a trusted Linux runtime, restart the independent engine to finalize a lost
worker. It does not automatically replay the task. For an interrupted record
with checkpoint_round, choose a fresh ID and run

    target/debug/wex-sp-parity "$RUN" graph-recover original continued

The single slot must be free. Keep the original directory and engine version.
The original interruption remains unchanged. Query continued normally.
Its first calculation is the round after the saved boundary. Previously
completed rounds after the checkpoint can be computed again. This operation
continues the fixed-pulse state only, not the old pause mode or control revision.

Interactive mode saves the first round, every tenth round and confirmed
pauses including single steps. Batch saves the first and every hundredth.
The state, observation prefix and cumulative clip count are committed with
the slot. A local checksum detects accidental changes, not malicious files.
Old tasks without a checkpoint cannot be continued. The completed report
does not carry the checkpoint and remains compatible with manual archive.

## Parameterized runs

Use fixed-pulse-v2 with the same topology and a required parameters object.
The gains array follows node order, one finite number in [-100,100] per
node. Scalar retain is in [0,1] and threshold in [0,1e9]. Each round
multiplies incoming signal by gain, adds retain times the prior value,
clips to +/-1e9 and zeros absolute values strictly below threshold.
V1 inputs remain strict and do not accept parameters.

After confirmed pause, graphClient.setGain(id, cell, gain, revision)
changes a V2 task only. The /gain action commits the edit and checkpoint
together. A new revision is returned, stale edits fail with 409. The next
round uses the new gain. Up to 256 changes are recorded with old/new gain,
cell ID, completed round, revision and endpoint (not a user identity).
The original submission stays immutable. Archive verification replays the
history and compares the result. The prototype page now submits V2 jobs.
Choose a fresh ID if an older V1 demo already used the same name.

When an engine exits, restart it and look up the old ID. The direct page
offers explicit recovery under a new ID for interrupted jobs with a saved
checkpoint. The /recover action accepts a target ID and queues continuation.
Wait for engine startup to finalize the interruption. Use the new ID to
check status. No automatic continuation or mutation of the source occurs.

## Synthetic mechanism trace (Linux CLI)

From wex-server, run cargo build --locked --bin mechanism-trace.
Send a single JSON request on stdin, for example

    echo '{"plan":{"format":"capacity-probe-v1","capacity":1,"depth":2,"inputs":[[3,-1],[2,-2],[0,0]]},"until":2}' | target/debug/mechanism-trace
    echo '{"plan":{"format":"clock-probe-v1","inputs":[[3,1,0],[4,1,1],[5,0,0]]},"until":2}' | target/debug/mechanism-trace

Save stdout. To resume, copy its checkpoint object into the top level of
the same request and increase until to 3. The runner recomputes the prefix
to check state consistency, then emits only the new frames and a checkpoint.
This checks state equivalence, not provenance or integrity of the plan.
Omit checkpoint for replay. Each invocation stops at the requested round.
Limit input including checkpoint to 256 KiB and plans to 1000 rounds.
Capacity traces use two signed lines with one round in transit, then FIFO
service and newest-batch eviction. Pending excludes transit. Clock inputs
are [data, first, second] with level 1 high, sampled on the next round.
Only the two probe channels are observed. No listener or background job.

These isolated runners do not extend fixed-pulse-v1/v2, graph-engine,
the manager, or archives. The branch lacks WEX-SP-Rust-Plan.md,
WEX-SP-PC-P0-P1.md and Node PC 0.1 reference sources. Pending comparison
covers waveforms, periods, seeded randomness, delays, ports, connection
attributes, overrides, logic, memory, events, queues and observers.
The graph kernel already supports edge weights, copy/split, one-round
propagation, selected observers and V2 gains, retention and threshold.
Confirm ordering of receiver service, gain and threshold and clock wiring
before combining mechanisms. No Node equivalence is claimed.

## Mechanism jobs in graph-engine

The standalone CLI above remains available. With matching new binaries, pass
the inner plan object alone to graph-submit or the graph task PUT endpoint.
Both probe formats run as separate jobs under mechanism-probe/0.1.0.
Do not mix pulse parameters or gain edits into probe jobs. Existing pulse
snapshots, checkpoints and result tags are unchanged. Older binaries cannot
read probe records. Use separate directories when comparing versions.

Each input row advances one round. Capacity observations are signed actual,
absolute pending and dropped per line (suffixes _1 and _2), plus batches.
Clock observations are rising_1, rising_2 (0 or 1), output_1 and output_2.
Status includes checkpoint_signals at checkpoint_round when available.
The HTTP result uses mechanism-http-result-v1. The engine retains at most
7 x 1000 observed doubles (56 KB of signal payload) plus queue and snapshot.
Explicit recovery checks the saved memory and channels against prefix replay.
Archive import verifies the completed report by running the plan again.
These synthetic jobs establish no combined V2/Node mechanism semantics.

The local synthetic graph page offers pulse, FIFO and clock presets.
Choose a new task ID for each run. While paused the page shows the saved
checkpoint channels. Reopen by ID after reconnecting. After completion
the frame slider reads the returned observations locally without sending
control requests. Probe plans do not accept V2 gain edits.

## Linux pulse diagnostics

Run cargo test --locked -p wex-engine --test graph_baseline (add --release for optimized
measurements). Each WEX_RING line uses a fresh test process, one warmup,
then three samples per metric (median). A V1 unit pulse circulates in a
100/128/500-node ring with 1 or 32 channels sampled every round. Compute
includes parsing and validation over 1000 rounds. Checkpoint timings cover
in-memory JSON at round 500. Resume includes validation and the remaining
500 rounds. VmHWM covers the entire case including test buffers. No disk
sync or archive costs are included. Compare only matching builds and hosts.

## Versioned receiver and clock jobs

The new formats model bounded synthetic subsets of 2.11. They accept the
same request envelope as the v1 probes and are independent of fixed-pulse-v2.

    {"format":"capacity-probe-v2","capacity":5,"depth":1,"gain":2,"retain":0,"threshold":8,"inputs":[[10,0],[0,0],[0,0]]}
    {"format":"clock-probe-v2","inputs":[[1,2,0],[2,3,0],[3,0,-1],[4,0.5,2],[0,0,0]]}

Rows represent source levels, visible at the destination one round later.
In capacity v2, zero bypasses limiting. Signed arrivals consume absolute
capacity in FIFO order. Per-line served counts absolute service before
cancellation. Output uses net arrivals times gain plus retained previous
output, clipped to +/-1e9, then zeroed strictly below threshold magnitude.
Clipped counts are reported separately. Clock v2 samples on a transition
from nonpositive to positive, including fractional levels. V1 keeps the
zero service budget and integer level-1 predicate for existing snapshots.
The maximum channel count for these new jobs is 11 (88 KB of doubles).

## Periodic and seeded input graphs

Use the fixed-pulse-v2 fields including parameters, set format to
input-graph-v1 and add exactly one input object. {"periodic":3} injects
amount at rounds 1, 4, 7 and so on (period 1 through 1000000).
{"random":11} supplies an unsigned 32-bit initial seed. Each round
advances the seed once and scales amount by the resulting fraction.
Resume reconstructs the generator from the immutable seed and completed
round count, bounded by the existing 1000-round limit. Gain edits do not
consume draws. Pulse formats continue to reject the input field.
The HTTP result tag is input-graph-http-result-v1. Choose the periodic
or seeded five-board preset on the synthetic page to inspect the traces.

## Durable sequential graph batches (Linux)

With an existing trusted runtime directory, submit a sweep on stdin.
Start graph-engine once in another terminal, before or after submission.

    target/debug/wex-sp-parity "$RUN" graph-batch scan <<'JSON'
    {"base":{"format":"input-graph-v1","input":{"random":11},"nodes":["a"],"edges":[],"source":"a","route":"copy","rounds":100,"amount":1,"observers":["a"],"parameters":{"gains":[1],"retain":0,"threshold":0}},"cases":[{},{"seed":42},{"amount":2},{"parameters":{"gains":[-1],"retain":0,"threshold":0}}]}
    JSON
    target/debug/wex-sp-parity "$RUN" graph-engine
    target/debug/wex-sp-parity "$RUN" graph-batch-status scan

Batch IDs use the task alphabet with at most 61 characters. Cases get
scan-01 through scan-04 here. Each inherits the original base independently.
The base accepts fixed-pulse-v1, fixed-pulse-v2 or input-graph-v1. A seed
requires a random input. Override parameters as a complete object. All
cases are validated before admission. Limits are 1–64 cases, 256 KiB
input and 1 MiB total expanded snapshot bytes. There is one active batch
and one engine slot per runtime. No new listener or parallel workers.

A retry with the same ID and expanded snapshots returns existing status.
Conflicting IDs and new submissions while busy fail. A finished batch
can include interrupted or failed cases. Read each case status. After
engine loss, restart graph-engine to finalize the interrupted case and
drain the rest. Use graph-recover with a new ID once the batch finishes.
Each completed case uses the ordinary graph result and archive commands.
Keep all runtime records and manifests together. External file deletion
is unsupported. The checksum detects accidental manifest damage only.

The same manifest is accepted by PUT /demo/v1/graph-batches/{id} on
serve-engine and graph-web. GET at that path returns per-case status.
The existing loopback, same-origin and demo-header checks apply. New
admission returns 202, identical retries 200, conflicts 409 and busy 503.
The in-process serve mode does not run batches. On the direct graph page,
enter a batch ID and comma-separated seeds to submit the synthetic five-board
random graph. Query by ID after reconnecting and select a completed case
to inspect its ordinary graph result. Repeated seeds are separate cases.

## Standalone Linux runtime

From the workspace root, cargo build --locked -p wex-runtime builds the
persistent worker without the service, web assets, Axum or Tokio. In
wex-server, point RUN at an existing trusted local directory. Use the
same build version for all participants. Submit a snapshot before or
after starting the worker.

    target/debug/wex-runtime "$RUN" graph-submit trial < pulse.json
    target/debug/wex-runtime "$RUN" graph-engine

In another terminal, read the completed JSON report. A missing, unfinished
or interrupted task returns a nonzero exit status without a report.

    target/debug/wex-runtime "$RUN" graph-result trial

The same executable accepts graph-batch, graph-batch-status, graph-recover,
graph-archive, graph-export and graph-import with the arguments above.
The original wex-sp-parity executable delegates those commands to the same
runtime. Only one worker may own a directory. Use wex-sp-parity for
serve-engine or graph-web. The latter starts its own worker.
The separate wex-engine executable still runs just one snapshot on stdin.
