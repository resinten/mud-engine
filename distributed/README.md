# MUD Cluster

Run `mud-cluster` to try a partitioned rules engine. The single executable starts two private local workers, reads lines from stdin and writes one JSON response per line. It needs no config file, service, open port, SSH installation or data directory. EOF ends the session and discards its in-memory state.

For a game or a single-process pipeline, keep running **`mud`** or using your existing binding. All of those work independently. The optional cluster has its own Cargo workspace, lockfile, tests, build workflow and downloads. Only the worker depends on the core at runtime, through its ordinary public Rust API.

## Try it

Unpack the cluster archive and run `./mud-cluster` (`mud-cluster.exe` on Windows). Enter these lines, or run `./mud-cluster < demo.mud` in a shell that supports input redirection.

```text
begin
CanTake(zone,name,item) :- Player(zone,name), Item(zone,item)
Player(0,"tom")
Item(0,"torch")
Player(1,"eve")
Item(1,"key")
commit
?CanTake(zone,name,item)
?CanTake(0,"tom","key")
status
```

Tom can take the torch in zone 0. Eve can take the key in zone 1. The second query returns `{"rows":[]}` because Tom and the key are in different zones. A fully bound match returns `{"rows":[{}]}`.

## Choose a partition key

Put the tenant, zone or other ownership key **first in every predicate**. Choose a key that keeps related facts together and distributes load evenly. Every key's facts, indexes and derived rows must fit on one worker. A single hot tenant can still overwhelm it.

- Integers and quoted strings are distinct. Routing uses 64-bit FNV-1a over the UTF-8 bytes of the canonical JSON literal, modulo the worker count.
- Workers each own a separate MUD engine. Facts go to the owner. Rule definitions go to every worker. Recursion within a key works, including removals.
- Every predicate in a rule, including the head, or in a joined query must use the same first variable or the same literal. The coordinator rejects zero-argument predicates, cross-key joins and anonymous keys in joins. For example, `Connected(a,c) :- Edge(a,b), Edge(b,c)` needs data exchange. Use `Connected(t,a,c) :- Edge(t,a,b), Edge(t,b,c)` if the graph belongs to tenant `t`.
- A bound key goes directly to one worker. An unbound key fans out to all workers. The coordinator sorts and deduplicates the projected rows. `?Player(_,name)` can therefore return a name just once even if it appears in multiple zones.

## Drive a stream

| Command | Effect |
| --- | --- |
| `Player(0,"tom")`, `-Player(0,"tom")` | Add or remove a fact. The same signs apply to rules. |
| `begin`, `commit`, `rollback` | Buffer one transaction, publish its net delta or discard it. Validation runs at commit. Reads see the previous committed state. |
| `?Player(0,name)` | Read the current rows. |
| `tables`, `rules Can` | List tables with global counts or rules, optionally by prefix. |
| `status` | Inspect live, durable and checkpoint epochs, scheduling, halt state and per-shard counts. |
| `subscribe ["CanTake"]`, `subscribe []`, `subscribe *` | Emit changes for specific tables, none or all. All views remain queryable. Defaults to all on each new session. |
| `checkpoint` | Save a coordinated snapshot now when running with `--state`. |
| `halt` | Pause writes and automatic checkpoints. Queries and explicit checkpoints remain available. |
| `restore` or `restore 42` | While halted, discard changes since the latest complete checkpoint. The optional number checks its epoch. |
| `resume` | Allow writes and automatic checkpoints again. |

Every successful transaction advances the epoch, including a no-op. A standalone mutation is a transaction. A client error returns an `error` field and cancels any open batch. Send one request at a time and consume its response before sending more.

For repeatable ingestion, send JSON batches starting at epoch 1 on fresh state. Each input is one line.

```jsonl
{"epoch":1,"changes":["Out(t,x) :- Watch(t,x), Enabled(t,x)","Watch(0,42)","Enabled(0,42)"]}
{"epoch":2,"changes":["-Enabled(0,42)"]}
{"epoch":2,"changes":["-Enabled(0,42)"]}
```

The last two requests return the same removal. Only an exact retry of the most recent epoch and ordered change strings returns its saved response. Gaps, older epochs and conflicting retries are rejected. Persist the source position and use the epoch to deduplicate output at the sink. A successful commit in MUD alone cannot guarantee exactly-once delivery to another system.

## Attach a live console

The standard build excludes the debug listener. Download the **mud-cluster-development-only** archive for your platform to get a development coordinator and the regular `mud` client. Even this build opens no listener until you pass a debug flag. Workers never listen.

Start the coordinator in one terminal. Leave its stdin open for your application or interactive commands.

```sh
./mud-cluster --state ./stream-state --debug
```

The coordinator prints one JSON line on **stderr** with the assigned port, a fresh 32-digit hex token and the write permission. Keep that line private. JSON replies for your producer continue on stdout. In a second terminal, replace 49152 with the printed port and paste the token at the prompt.

```sh
./mud --connect 49152 --pretty
```

The stock client displays “Attached to game”. You are connected to the coordinator and can inspect all shards. Try `status`, `tables`, `rules Can` or `?Player(zone,name)`. Type `:quit` to detach. For scripts, use `mud --connect PORT --json` with `MUD_DEBUG_TOKEN` set privately.

- **`--debug`** allows inspection only. Choose it when an application owns the sequence of numbered batches.
- **`--debug-write`** also allows fact and rule edits, transactions, `checkpoint`, `halt`, `restore` and `resume`. Every console commit advances the shared epoch and replaces the previous retry record. Pause or coordinate numbered producers before editing. Only the console receives its commit response. The producer's subscription filter applies to the delta. Queries can still inspect every view.
- Stdin and the console stage separate batches. Reads see committed data. An open stdin transaction blocks console edits. Disconnecting drops uncommitted console changes. A command already submitted may finish after disconnect. Only stdin can change subscriptions or send numbered batches.
- One authenticated client can connect at a time, on 127.0.0.1 only. For a remote coordinator, tunnel the port over SSH, for example `ssh -N -L 127.0.0.1:49152:127.0.0.1:49152 user@coordinator`, then connect locally. The console protocol by itself is unencrypted. Use trusted development environments and keep stderr out of shared logs.
- The client accepts commands up to 64 KiB and times out after ten seconds without response data. Long queries and checkpoints block the coordinator. If the client disconnects, reconnect and inspect `status` before retrying. For long checkpoints use stdin.

To build and test the development tools from the repository root, run

```sh
cargo build --release --locked --bin mud
cargo build --release --locked --manifest-path distributed/Cargo.toml --features debug-server
python3 distributed/debug_smoke.py
```

The binaries are `target/release/mud` and `distributed/target/release/mud-cluster`. The development build uses the same output path as the standard cluster build.

## State storage

Omit `--state` for an ephemeral session. Use `--state ./stream-state` for a local directory. For S3, install the optional adapter **on the coordinator** and use a dedicated bucket prefix.

```sh
python3 -m pip install ./mud_state_s3-*.whl
./mud-cluster --workers 4 --state s3://my-bucket/streams/orders
```

The wheel comes with the cluster archive. From source use `python3 -m pip install ./distributed/adapters/s3` in the repository root. Use a single active coordinator per prefix. **New S3 worlds write only at checkpoints.** An acknowledged batch can still be lost before the next successful checkpoint. Keep the source available for replay. Existing journaled worlds keep journaling unless you explicitly switch modes.

See [State adapters](STATE.md) for credentials, recovery, permissions, costs and the executable plugin protocol.

## Multi-machine execution and recovery

```sh
./mud-cluster --workers 4 --state ./stream-state
./mud-cluster --ssh host-a --ssh host-b --ssh host-c --state ./remote-state
```

Use 1–256 local workers or repeat `--ssh` once per remote worker. Install the same `mud-cluster` build for each host's architecture on its noninteractive PATH. Use trusted hosts with preconfigured SSH authentication and verified host keys. The coordinator invokes `mud-cluster worker` over each private SSH session. SSH config aliases work. Remote startup scripts must keep stdout clear. Closing a session discards the worker's world.

For local state, choose a dedicated directory on a durable filesystem. An exclusive lock prevents a second local writer. The coordinator serializes commands and stages changes on every affected worker before committing. Transport, publication and worker failures stop the coordinator. After restarting with the same location and worker count, read `status` to find the recovered epoch.

### Checkpoint frequency

```sh
./mud-cluster --state s3://my-bucket/streams/orders --checkpoint-interval 60 --checkpoint-every 500
./mud-cluster --state ./data --durability checkpoint --checkpoint-interval 0
```

The first command checkpoints after 60 seconds of unsaved changes or 500 successful batches, whichever comes first. The second uses manual checkpoints only. These flags require `--state`.

| Setting | Behavior |
| --- | --- |
| `--durability checkpoint` | New S3 and other adapter locations default to this mode. Only checkpoints persist new batches. The default interval is 300 seconds. |
| `--durability journal` | New local directories and existing journaled worlds default to this mode. Each successful commit is durable. Automatic snapshots default to off. |
| `--checkpoint-every N` | Snapshot on the Nth committed batch since the last checkpoint. Retries, errors and rollbacks do not advance the count. A successful no-op advances the epoch. |
| `--checkpoint-interval SECONDS` | Start the clock on the first unsaved commit. It runs even with idle stdin. A clean cluster never snapshots on a timer. |

Supplying either frequency flag replaces the default schedule. Zero disables that trigger. Pass the flags again on restart. A timer can snapshot committed state while a client has buffered a transaction. It never includes uncommitted writes. Automatic snapshots run synchronously on the coordinator and produce no extra response lines. A busy coordinator may start a timed snapshot late. There is **no implicit checkpoint on exit**. Before a planned stop, halt producers, send `checkpoint` and wait for the reply.

### Restore from a client

Use stdin or an authenticated write-enabled debug terminal. Pause the source first, finish open transactions and inspect `status`. For example, if checkpoint 42 is the recovery target, run

```text
halt
status
restore 42
?Player(zone,name)
resume
```

`halt` keeps the process running and suspends automatic checkpoints. It invalidates earlier staged debug writes. Only the latest completed checkpoint is retained. `restore 42` refuses to proceed if the latest checkpoint is different. Bare `restore` uses the latest checkpoint. **Restore discards all later changes, including durable journal entries.** After restore the cluster remains halted so you can inspect it and reset source offsets. The next batch after `resume` in this example is 43. Halt is session-local to the running coordinator and clears on restart. Normal startup recovers the latest durable state, including any published journal tail.

`status` exposes `epoch` (live), `durable_epoch` (restart point), and `checkpoint_epoch` (explicit restore point). A null durable epoch means persistence is disabled. Checkpoint epoch zero means no snapshot yet. Persist source offsets only through the durable epoch. After a crash, replay all missing inputs in order. Rollback emits no compensating deltas to external sinks. Coordinate those systems separately.

### Checkpoint publication

1. The coordinator pauses command processing at the latest committed epoch. Repeating a checkpoint at that epoch is a no-op.
2. Each worker in turn saves its complete local state. The coordinator streams and checksums each shard file, then syncs it locally or uploads it through the adapter. All workers stay at the same epoch throughout.
3. After every shard succeeds, the coordinator atomically replaces `CURRENT`, then reclaims old snapshots and journal entries. It keeps the latest batch and response for retries. A success reply looks like `{"checkpoint":42,"ok":true}`.
4. If a worker or disk operation fails before publication, restart uses the previous manifest and ignores incomplete files. Recovery verifies the selected snapshots and replays committed batches through the latest published epoch. External source offsets and sink acknowledgements remain the application's responsibility.

With local storage, allow disk for the journal and old and new snapshots on the coordinator. An adapter requires temporary space for one shard or journal entry at a time. Each worker also needs temporary space for its own shard. Unix builds sync directory changes. Windows power-loss durability depends on filesystem behavior.

## Scope of this first version

This is an experimental single-coordinator runtime. State can span multiple workers' RAM. The coordinator holds the current batch, its output, the latest retry record and any query results in memory. Filter subscriptions and prefer bounded queries. Client lines and transactions are limited to 8 MiB. A client line exceeding that size or a worker frame over 64 MiB ends the session. Binary snapshot transfers stream separately.

Plan capacity using the largest shard and total encoded snapshot size. The coordinator streams one shard through disk at a time. Each worker encodes its full shard in memory and, on restore, releases the old world before loading the encoded bytes and rebuilding indexes. A failed live import stops the cluster before it can serve a mixed world. Checkpoints still pause commits for the full serial export. For example, 1 TiB of encoded data over a single 10 Gbit/s link takes at least 14.7 minutes per pass before serialization, disk or upload overhead. Measure actual snapshot bytes and pause times before choosing an interval. Terabyte-scale operation is unverified.

There is no automatic failover, cross-key exchange, replication of fact data, online resharding or broker integration. Back up the coordinator state while stopped. Keep using the same binary version with existing state during this experimental phase.

## Build and check from the repository root

```sh
cargo build --locked --release --manifest-path distributed/Cargo.toml
distributed/target/release/mud-cluster < distributed/demo.mud
cargo test --locked --release --workspace --manifest-path distributed/Cargo.toml
cargo build --release --locked --bin mud
python3 distributed/smoke.py
python3 distributed/examples/stream.py
```

The smoke test checks core dependency isolation and runs each executable alone with no arguments. On Linux it also kills a worker and verifies recovery. The synthetic stream uses four local workers, 102,400 input facts and a four-table join. It checks retractions, checkpoint recovery and retry in a disposable directory. Pass `--entities 100000 --ssh host-a --ssh host-b` to try a larger run across hosts.
